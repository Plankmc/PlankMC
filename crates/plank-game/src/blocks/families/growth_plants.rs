//! The M9b plant families (design D39; package FA): placement, survival, shape updates and
//! survival ticks of the plants M9 deferred. Their growth (random ticks, bone meal) is
//! [`crate::growth`]'s and [`crate::interaction::bone_meal`]'s.
//!
//! * **Bamboo** (`BambooStalkBlock`, `BambooSaplingBlock`): the bamboo item refuses a fluid
//!   and needs `#supports_bamboo` below; it places a sapling on soil, bamboo of age 0 on a
//!   sapling, bamboo as thick as the bamboo below (or above, on soil under a stalk). A stalk
//!   that loses its soil schedules a tick of delay 1 that destroys it with drops; it thickens
//!   (age 1) under a thicker stalk. A sapling goes at once without soil and turns into bamboo
//!   when bamboo grows above it.
//! * **Growing plants** (twisting, weeping and cave vines; kelp is
//!   [`super::water_plants`]'s): a head or body hangs from (or stands on) a sturdy face or
//!   its own plant; placed in front of its own plant it is a body, otherwise a head with a
//!   random age from 0 to 24 (`nextInt(25)` of the level random). A head that gets its own
//!   plant in front becomes a body, a body that loses it becomes a head with a random age from
//!   the level random (cave vines keep their `berries` both ways). Losing the support schedules
//!   a tick of delay 1 that destroys the block with drops.
//! * **Pitcher crops** (`PitcherCropBlock`): placed as the lower half at age 0 (a plain item,
//!   no upper half), on `#supports_crops` with raw light (no darkening) of 8 or more for the
//!   lower half; from age 3 the two halves follow each other like a two-high plant, below
//!   that the crop goes whenever it cannot survive.
//! * **Attached stems**: revert to their stem at age 7 when the fruit they face goes; on
//!   their soil otherwise.
//! * **Mangrove propagules**: placed planted at age 4, waterlogged in a water source; planted
//!   ones need `#supports_mangrove_propagule` below, hanging ones
//!   `#supports_hanging_mangrove_propagule` above; either goes at once without it (vanilla
//!   schedules no tick).
//! * **Small dripleaf** (`SmallDripleafBlock`, a two-high plant): needs room above, faces away
//!   from the player, waterlogged in any water; the lower half stands on
//!   `#supports_small_dripleaf`, or on `#supports_vegetation` in a water source; the halves go
//!   together, at once (no tick).
//! * **Hanging moss**: hangs under a full face or more hanging moss; `tip` when no moss is
//!   below; without support a tick of delay 1 destroys it with drops.
//! * **Mossy carpets** (`MossyCarpetBlock`): a base carpet on anything but air, with a low
//!   side against every wall it touches, tall where the carpet above has that side; a carpet
//!   without base stands on a base carpet and keeps only sides the carpet below has. Placing a
//!   base carpet may put a topper above it, each side kept on a coin flip of the level random.
//! * **Shelf mushrooms**: on the side of a sturdy face, the first horizontal look direction
//!   that holds.
//! * **Mushrooms** (`MushroomBlock`): on `#overrides_mushroom_light_requirement`, or on a solid
//!   render block in raw light below 13.
//! * **Dried ghasts**: face away from the player, waterlogged in a water source, and play
//!   their place sound (their stages are [`crate::growth::eggs`]').
//!
//! Vanilla draws a head's placement age from the level random in `getStateForPlacement`;
//! placement sees the world read-only here, so [`state_for_placement`] reads the number from a
//! copy of the level random and [`set_placed_by`] draws it from the level random itself, which
//! leaves the random where vanilla's draw does. The small dripleaf's upper half is written by
//! the placement like any two-high plant's (`interaction::place`, through
//! [`super::double::other_half`]); the mossy carpet's topper applies at once rather than
//! through Paper's capture.

use plank_data::light::SOLID_RENDER;
use plank_types::BlockPos;

use super::plants::has_crop_light;
use super::state::{
    self, default_of, dir_name, get, get_bool, get_dir, get_int, in_static_tag, in_tag, is_air,
    name, same_block, sturdy, with, with_bool, with_dir, with_int,
};
use super::tier2_multiface::can_attach_to;
use super::{Family, family};
use crate::blocks::ShapeUpdate;
use crate::blocks::reactor::{GrowingKind, Reactor, reactor};
use crate::blocks::sign::play_block_sound;
use crate::interaction::place_context::PlaceContext;
use crate::loot::random::RandomSource;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::light::raw_brightness;
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, destroy_block, relative};

/// `GrowingPlantHeadBlock.MAX_AGE`: a head's age is below it at placement.
pub const MAX_HEAD_AGE: i32 = 25;
/// The delay of the survival tick an unsupported bamboo stalk, growing plant or hanging moss
/// schedules.
const SURVIVAL_TICK_DELAY: i32 = 1;
/// From this age a pitcher crop has two halves
/// (`PitcherCropBlock.DOUBLE_PLANT_AGE_INTERSECTION`).
const PITCHER_DOUBLE_AGE: i32 = 3;
/// The age a mangrove propagule is placed with (`MangrovePropaguleBlock.MAX_AGE`).
const PROPAGULE_PLACED_AGE: i32 = 4;
/// The age an attached stem's stem gets back (`StemBlock.MAX_AGE`).
const STEM_MAX_AGE: i32 = 7;
/// Mushrooms need raw light below this (unless their soil overrides it).
pub(crate) const MUSHROOM_MAX_LIGHT: i32 = 13;

const BAMBOO: &str = "minecraft:bamboo";
const BAMBOO_SAPLING: &str = "minecraft:bamboo_sapling";
const PALE_MOSS_CARPET: &str = "minecraft:pale_moss_carpet";

/// `Direction.Plane.HORIZONTAL` in iteration order: north, east, south, west.
const PLANE: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// `getStateForPlacement` of these families (`state` is the default state, waterlogged in a
/// water source when the block has the property); `None` refuses the placement.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    match family(state) {
        Family::Bamboo => bamboo_for_placement(world, pos),
        Family::GrowingHead | Family::GrowingBody => Some(growing_for_placement(world, state, pos)),
        Family::Propagule => Some(with_int(state, "age", PROPAGULE_PLACED_AGE)),
        Family::SmallDripleaf => {
            let max_y = world.min_y() + world.height() - 1;
            let above = world.state(relative(pos, Direction::Up));
            if pos.y >= max_y || !super::can_be_replaced(world, above, context) {
                return None;
            }
            let facing = context.horizontal_direction().opposite();
            let state = with_dir(state, "facing", facing);
            Some(with_bool(
                state,
                "waterlogged",
                state::is_water(world.state(pos)),
            ))
        }
        Family::MossyCarpet => Some(mossy_updated(world, state, pos, true)),
        Family::ShelfMushroom => context
            .nearest_looking_directions()
            .into_iter()
            .filter(|direction| state::is_horizontal(*direction))
            .map(|direction| with_dir(state, "facing", direction.opposite()))
            .find(|candidate| can_survive(world, *candidate, pos)),
        Family::DriedGhast => Some(with_dir(
            state,
            "facing",
            context.horizontal_direction().opposite(),
        )),
        // Bamboo saplings, pitcher crops, attached stems, hanging moss and mushrooms: the
        // default state.
        _ => Some(state),
    }
}

/// `canSurvive` of these families.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let below = world.state(relative(pos, Direction::Down));
    let above = world.state(relative(pos, Direction::Up));
    match family(state) {
        Family::Bamboo | Family::BambooSapling => in_static_tag(below, "minecraft:supports_bamboo"),
        Family::GrowingHead | Family::GrowingBody => {
            growing(state).is_none_or(|(kind, _)| growing_can_survive(world, kind, pos))
        }
        Family::PitcherCrop => {
            let lower = get(state, "half") == Some("lower");
            if lower && !has_crop_light(world, pos) {
                return false;
            }
            double_plant_can_survive(state, below, |soil| {
                in_static_tag(soil, "minecraft:supports_crops")
            })
        }
        Family::AttachedStem => attached_stem(state).is_none_or(|stem| in_tag(below, stem.support)),
        Family::Propagule => {
            if get_bool(state, "hanging") {
                in_static_tag(above, "minecraft:supports_hanging_mangrove_propagule")
            } else {
                in_static_tag(below, "minecraft:supports_mangrove_propagule")
            }
        }
        Family::SmallDripleaf => double_plant_can_survive(state, below, |soil| {
            // `SmallDripleafBlock.mayPlaceOn`: the water source is read at the dripleaf's
            // position (at placement, the block it replaces).
            in_static_tag(soil, "minecraft:supports_small_dripleaf")
                || (state::is_water_source(world.state(pos))
                    && in_static_tag(soil, "minecraft:supports_vegetation"))
        }),
        Family::HangingMoss => can_attach_to(above, Direction::Up) || same_block(above, state),
        Family::MossyCarpet => {
            if get_bool(state, "bottom") {
                !is_air(below)
            } else {
                same_block(below, state) && get_bool(below, "bottom")
            }
        }
        Family::ShelfMushroom => get_dir(state, "facing")
            .is_some_and(|facing| sturdy(world.state(relative(pos, facing.opposite())), facing)),
        Family::Mushroom => {
            if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
                // `MushroomBlock.canSurvive`: only the support (`canSupportCenter`, a
                // CENTER-sturdy up face). The light and the override tag moved to the spread
                // target (`canSpreadTo`, see `growth::mushroom`).
                state::supports_center(
                    world,
                    relative(pos, Direction::Down),
                    plank_data::shapes::Face::Up,
                )
            } else {
                in_static_tag(below, "minecraft:overrides_mushroom_light_requirement")
                    || (raw_brightness(world, pos, 0) < MUSHROOM_MAX_LIGHT
                        && is_solid_render(below))
            }
        }
        _ => true,
    }
}

/// `updateShape` of these families (the water tick of a waterlogged state is scheduled first
/// by [`super::update_shape`], as every one of these classes does).
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let pos = update.pos;
    let survives = |world: &dyn BlockWorld| can_survive(world, state, pos);
    match family(state) {
        Family::Bamboo => {
            if !survives(world.as_dyn()) {
                schedule_block_tick(world, pos, state, SURVIVAL_TICK_DELAY);
            }
            let neighbour = update.neighbor_state;
            if update.direction == Direction::Up
                && name(neighbour) == BAMBOO
                && age(neighbour) > age(state)
            {
                // `cycle(AGE)`: 0 becomes 1 (only a thinner stalk gets here).
                with_int(state, "age", (age(state) + 1) % 2)
            } else {
                state
            }
        }
        Family::BambooSapling => {
            if !survives(world.as_dyn()) {
                0
            } else if update.direction == Direction::Up && name(update.neighbor_state) == BAMBOO {
                plank_data::default_state!(BAMBOO).unwrap_or(state)
            } else {
                state
            }
        }
        Family::GrowingHead => match growing(state) {
            Some((kind, _)) => head_update(world, update, kind),
            None => state,
        },
        Family::GrowingBody => match growing(state) {
            Some((kind, _)) => body_update(world, update, kind),
            None => state,
        },
        Family::PitcherCrop if age(state) >= PITCHER_DOUBLE_AGE => {
            double_plant_update(world.as_dyn(), update)
        }
        Family::SmallDripleaf => double_plant_update(world.as_dyn(), update),
        Family::AttachedStem => match attached_stem(state) {
            Some(stem)
                if get_dir(state, "facing") == Some(update.direction)
                    && name(update.neighbor_state) != stem.fruit =>
            {
                default_of(stem.stem).map_or(state, |s| with_int(s, "age", STEM_MAX_AGE))
            }
            _ if survives(world.as_dyn()) => state,
            _ => 0,
        },
        Family::PitcherCrop | Family::Propagule | Family::Mushroom => {
            if survives(world.as_dyn()) {
                state
            } else {
                0
            }
        }
        Family::HangingMoss => {
            if !survives(world.as_dyn()) {
                schedule_block_tick(world, pos, state, SURVIVAL_TICK_DELAY);
            }
            let below = world.state(relative(pos, Direction::Down));
            with_bool(state, "tip", !same_block(below, state))
        }
        Family::MossyCarpet => {
            if !survives(world.as_dyn()) {
                return 0;
            }
            let updated = mossy_updated(world.as_dyn(), state, pos, false);
            if mossy_has_faces(updated) { updated } else { 0 }
        }
        Family::ShelfMushroom => {
            let support_side = get_dir(state, "facing").map(Direction::opposite);
            if support_side == Some(update.direction) && !survives(world.as_dyn()) {
                0
            } else {
                state
            }
        }
        _ => state,
    }
}

/// The scheduled survival tick: an unsupported bamboo stalk, growing plant (head or body) or
/// hanging moss is destroyed with drops. Saplings, propagules and small dripleaves have no
/// tick (they go at once in their shape update).
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let ticked = matches!(
        family(state),
        Family::Bamboo | Family::GrowingHead | Family::GrowingBody | Family::HangingMoss
    );
    if ticked && !can_survive(world.as_dyn(), state, pos) {
        destroy_block(world, pos, true, None, UPDATE_LIMIT);
    }
}

/// `setPlacedBy` of these families: a growing plant's head draws its placement age from the
/// level random (see the module documentation), a base mossy carpet writes its topper, a
/// dried ghast plays its place sound. (The small dripleaf's upper half is the placement's,
/// like every two-high plant's.)
pub fn set_placed_by(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    match family(state) {
        Family::GrowingHead => draw_head_age(world),
        Family::MossyCarpet => {
            let Some((previous, mut topper)) = topper_candidate(world.as_dyn(), pos) else {
                return;
            };
            for direction in PLANE {
                let side = dir_name(direction);
                // `nextBoolean`, drawn only for the sides the topper has.
                if get(topper, side) != Some("none") && world.context().random.next(1) == 0 {
                    topper = with(topper, side, "none");
                }
            }
            if mossy_has_faces(topper) && topper != previous {
                let above = relative(pos, Direction::Up);
                world.set_block_default(above, topper, UpdateFlags::ALL);
            }
        }
        Family::DriedGhast => {
            let sound = if get_bool(state, "waterlogged") {
                "minecraft:block.dried_ghast.place_in_water"
            } else {
                "minecraft:block.dried_ghast.place"
            };
            play_block_sound(world, pos, sound);
        }
        _ => {}
    }
}

/// The topper `MossyCarpetBlock.createTopperWithSideChance` makes above the base carpet at
/// `pos` when every side passes (bone meal's), or `None` when nothing goes above.
pub fn mossy_carpet_topper(world: &dyn BlockWorld, pos: BlockPos) -> Option<u16> {
    let (previous, topper) = topper_candidate(world, pos)?;
    (mossy_has_faces(topper) && topper != previous).then_some(topper)
}

// --- Growing plants ---------------------------------------------------------------------

/// A growing plant's head and body blocks and the direction it grows in.
struct GrowingPlant {
    head: &'static str,
    body: &'static str,
    growth: Direction,
}

const fn growing_plant(kind: GrowingKind) -> GrowingPlant {
    match kind {
        GrowingKind::Kelp => GrowingPlant {
            head: "minecraft:kelp",
            body: "minecraft:kelp_plant",
            growth: Direction::Up,
        },
        GrowingKind::TwistingVines => GrowingPlant {
            head: "minecraft:twisting_vines",
            body: "minecraft:twisting_vines_plant",
            growth: Direction::Up,
        },
        GrowingKind::WeepingVines => GrowingPlant {
            head: "minecraft:weeping_vines",
            body: "minecraft:weeping_vines_plant",
            growth: Direction::Down,
        },
        GrowingKind::CaveVines => GrowingPlant {
            head: "minecraft:cave_vines",
            body: "minecraft:cave_vines_plant",
            growth: Direction::Down,
        },
    }
}

/// The growing plant `state` belongs to, and whether it is the head.
fn growing(state: u16) -> Option<(GrowingKind, bool)> {
    match reactor(state) {
        Reactor::GrowingHead(kind) => Some((kind, true)),
        Reactor::GrowingBody(kind) => Some((kind, false)),
        Reactor::Kelp => Some((GrowingKind::Kelp, true)),
        Reactor::KelpPlant => Some((GrowingKind::Kelp, false)),
        _ => None,
    }
}

/// Whether `state` is the head or the body of `kind`.
fn is_part_of(state: u16, kind: GrowingKind) -> bool {
    growing(state).is_some_and(|(k, _)| k == kind)
}

/// The placement age of a head: the next `nextInt(25)` of the level random, read from a copy
/// (placement sees the world read-only); [`draw_head_age`] draws it for real.
pub fn placement_head_age(world: &dyn BlockWorld) -> i32 {
    world
        .context_ref()
        .random
        .clone()
        .next_int_bounded(MAX_HEAD_AGE)
}

/// Draws a head's placement age from the level random (`setPlacedBy` of a placed head; the
/// value equals the one [`placement_head_age`] read).
pub fn draw_head_age(world: &mut dyn BlockWorld) {
    world.context().random.next_int_bounded(MAX_HEAD_AGE);
}

/// `GrowingPlantHeadBlock.getStateForPlacement(random)` from the level random: the head of
/// `kind` with a random age (a body turned head).
pub fn random_head(world: &mut dyn BlockWorld, kind: GrowingKind) -> u16 {
    let age = world.context().random.next_int_bounded(MAX_HEAD_AGE);
    default_of(growing_plant(kind).head).map_or(0, |head| with_int(head, "age", age))
}

/// `GrowingPlantBlock.getStateForPlacement`: a body in front of the plant's own blocks,
/// otherwise a head with its random placement age (a body block places its default).
fn growing_for_placement(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let Some((kind, head)) = growing(state) else {
        return state;
    };
    let plant = growing_plant(kind);
    let body = default_of(plant.body).unwrap_or(state);
    if !head || is_part_of(world.state(relative(pos, plant.growth)), kind) {
        body
    } else {
        with_int(state, "age", placement_head_age(world))
    }
}

/// `GrowingPlantBlock.canSurvive`: the block it grows from is its own plant or has a sturdy
/// face towards it (kelp also refuses `#cannot_support_kelp`).
fn growing_can_survive(world: &dyn BlockWorld, kind: GrowingKind, pos: BlockPos) -> bool {
    let plant = growing_plant(kind);
    let attached = world.state(relative(pos, plant.growth.opposite()));
    if kind == GrowingKind::Kelp && in_static_tag(attached, "minecraft:cannot_support_kelp") {
        return false;
    }
    is_part_of(attached, kind) || sturdy(attached, plant.growth)
}

/// `updateBodyAfterConvertedFromHead`: the body, with the head's berries for cave vines.
fn body_from_head(head: u16, kind: GrowingKind) -> u16 {
    let body = default_of(growing_plant(kind).body).unwrap_or(head);
    copy_berries(head, body)
}

/// Cave vines keep `berries` when a head and a body turn into each other.
fn copy_berries(from: u16, to: u16) -> u16 {
    if state::has(from, "berries") && state::has(to, "berries") {
        with_bool(to, "berries", get_bool(from, "berries"))
    } else {
        to
    }
}

/// `GrowingPlantHeadBlock.updateShape` (no fluid ticks: kelp is a water plant).
fn head_update(world: &mut dyn BlockWorld, update: &ShapeUpdate, kind: GrowingKind) -> u16 {
    let state = update.state;
    let growth = growing_plant(kind).growth;
    if update.direction == growth.opposite() {
        if !growing_can_survive(world.as_dyn(), kind, update.pos) {
            schedule_block_tick(world, update.pos, state, SURVIVAL_TICK_DELAY);
        } else if is_part_of(world.state(relative(update.pos, growth)), kind) {
            return body_from_head(state, kind);
        }
    }
    if update.direction == growth && is_part_of(update.neighbor_state, kind) {
        body_from_head(state, kind)
    } else {
        state
    }
}

/// `GrowingPlantBodyBlock.updateShape`: a body whose plant ends in front of it becomes a head
/// with a random age from the level random.
fn body_update(world: &mut dyn BlockWorld, update: &ShapeUpdate, kind: GrowingKind) -> u16 {
    let state = update.state;
    let growth = growing_plant(kind).growth;
    if update.direction == growth.opposite()
        && !growing_can_survive(world.as_dyn(), kind, update.pos)
    {
        schedule_block_tick(world, update.pos, state, SURVIVAL_TICK_DELAY);
    }
    if update.direction == growth && !is_part_of(update.neighbor_state, kind) {
        let head = random_head(world, kind);
        return copy_berries(state, head);
    }
    state
}

// --- Bamboo, two-high plants, stems -----------------------------------------------------

/// The `age` property (0 when absent).
fn age(state: u16) -> i32 {
    get_int(state, "age").unwrap_or(0)
}

/// `BambooStalkBlock.getStateForPlacement`.
fn bamboo_for_placement(world: &dyn BlockWorld, pos: BlockPos) -> Option<u16> {
    if !state::fluid_empty(world.state(pos)) {
        return None;
    }
    let below = world.state(relative(pos, Direction::Down));
    if !in_static_tag(below, "minecraft:supports_bamboo") {
        return None;
    }
    let bamboo = plank_data::default_state!(BAMBOO)?;
    if name(below) == BAMBOO_SAPLING {
        Some(with_int(bamboo, "age", 0))
    } else if name(below) == BAMBOO {
        Some(with_int(bamboo, "age", i32::from(age(below) > 0)))
    } else {
        let above = world.state(relative(pos, Direction::Up));
        if name(above) == BAMBOO {
            Some(with_int(bamboo, "age", age(above)))
        } else {
            plank_data::default_state!(BAMBOO_SAPLING)
        }
    }
}

/// `DoublePlantBlock.canSurvive` (and its subclasses'): the upper half stands on its lower
/// half, the lower half on soil `may_place_on` accepts.
fn double_plant_can_survive(
    state: u16,
    below: u16,
    may_place_on: impl FnOnce(u16) -> bool,
) -> bool {
    if get(state, "half") == Some("upper") {
        same_block(below, state) && get(below, "half") == Some("lower")
    } else {
        may_place_on(below)
    }
}

/// `DoublePlantBlock.updateShape`: a half whose other half is gone goes; otherwise
/// `VegetationBlock.updateShape` (gone when it cannot survive).
fn double_plant_update(world: &dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let half = get(state, "half");
    let lower = half == Some("lower");
    let neighbour = update.neighbor_state;
    let vertical = matches!(update.direction, Direction::Up | Direction::Down);
    let other_half_gone = vertical
        && lower == (update.direction == Direction::Up)
        && !(same_block(neighbour, state) && get(neighbour, "half") != half);
    if other_half_gone || !can_survive(world, state, update.pos) {
        0
    } else {
        state
    }
}

/// An attached stem's stem, fruit and soil tag.
struct AttachedStem {
    stem: &'static str,
    fruit: &'static str,
    support: &'static str,
}

fn attached_stem(state: u16) -> Option<AttachedStem> {
    Some(match name(state) {
        "minecraft:attached_pumpkin_stem" => AttachedStem {
            stem: "minecraft:pumpkin_stem",
            fruit: "minecraft:pumpkin",
            support: "minecraft:supports_pumpkin_stem",
        },
        "minecraft:attached_melon_stem" => AttachedStem {
            stem: "minecraft:melon_stem",
            fruit: "minecraft:melon",
            support: "minecraft:supports_melon_stem",
        },
        _ => return None,
    })
}

/// `BlockState.isSolidRender`: the occlusion shape is the full cube.
fn is_solid_render(state: u16) -> bool {
    plank_data::light::properties(state).is_some_and(|p| p.flags & SOLID_RENDER != 0)
}

// --- Mossy carpets ----------------------------------------------------------------------

fn is_mossy_carpet(state: u16) -> bool {
    name(state) == PALE_MOSS_CARPET
}

/// `MossyCarpetBlock.hasFaces`: the base or any side.
fn mossy_has_faces(state: u16) -> bool {
    get_bool(state, "bottom")
        || PLANE
            .iter()
            .any(|d| get(state, dir_name(*d)) != Some("none"))
}

/// `MossyCarpetBlock.getUpdatedState`: each side is low against a wall (`create_sides` or a
/// base carpet) or keeps its value, none without a wall; a low side is tall under a carpet
/// without base that has the side, and (for a carpet without base) none on a carpet that
/// lacks it.
fn mossy_updated(world: &dyn BlockWorld, mut state: u16, pos: BlockPos, create_sides: bool) -> u16 {
    let base = get_bool(state, "bottom");
    let create_sides = create_sides || base;
    let mut above = None;
    let mut below = None;
    for direction in PLANE {
        let side = dir_name(direction);
        let mut value = if can_attach_to(world.state(relative(pos, direction)), direction) {
            if create_sides {
                "low"
            } else {
                get(state, side).unwrap_or("none")
            }
        } else {
            "none"
        };
        if value == "low" {
            let above = *above.get_or_insert_with(|| world.state(relative(pos, Direction::Up)));
            if is_mossy_carpet(above)
                && get(above, side) != Some("none")
                && !get_bool(above, "bottom")
            {
                value = "tall";
            }
            if !base {
                let below =
                    *below.get_or_insert_with(|| world.state(relative(pos, Direction::Down)));
                if is_mossy_carpet(below) && get(below, side) == Some("none") {
                    value = "none";
                }
            }
        }
        state = with(state, side, value);
    }
    state
}

/// The first part of `createTopperWithSideChance`: the state above the carpet at `pos` and the
/// topper with every possible side, or `None` when no topper can go there (a base carpet
/// above, or a block that is neither a carpet nor replaceable).
fn topper_candidate(world: &dyn BlockWorld, pos: BlockPos) -> Option<(u16, u16)> {
    let above = relative(pos, Direction::Up);
    let previous = world.state(above);
    let carpet_above = is_mossy_carpet(previous);
    if (carpet_above && get_bool(previous, "bottom"))
        || !(carpet_above || state::replaceable(previous))
    {
        return None;
    }
    let no_base = with_bool(
        plank_data::default_state!(PALE_MOSS_CARPET)?,
        "bottom",
        false,
    );
    Some((previous, mossy_updated(world, no_base, above, true)))
}
