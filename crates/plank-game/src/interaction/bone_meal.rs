//! Bone meal (M9b design D34; package BM): `BoneMealItem.useOn`, the dispenser's bone meal
//! and the bone meal side of every block that takes it (`BonemealableBlock`).
//!
//! # Using it
//!
//! [`use_on`] is `BoneMealItem.useOn`, asked by the use dispatch once the clicked block's own
//! `useItemOn` passed: `growCrop` ([`grow_crop`]) on the clicked block; when that block is not
//! a valid target and the clicked face is sturdy, `growWaterPlant` ([`grow_water_plant`]) in
//! the block in front of that face. A use that did something sends level event 1505 (data 15)
//! at the block it grew and succeeds (the server swings for `growCrop`, the client for the
//! water); otherwise the click passes on to the rest of the dispatch. [`dispense`] is the
//! dispenser's bone meal: `growCrop` on the block in front, else `growWaterPlant` there
//! without a face, 1505 on success; the dispenser then clicks (1000) or fails (1001).
//!
//! `growCrop` on a valid target (`isValidBonemealTarget`) uses up one bone meal whatever
//! follows (a creative player keeps the count: the use dispatch restores it); the target's
//! success roll (`isBonemealSuccess`: saplings, planted propagules and azaleas roll 0.45,
//! mushrooms and fungi 0.4) decides whether it grows (`performBonemeal`). Every draw comes
//! from the level random ([`crate::world::WorldContext::random`]).
//!
//! `growWaterPlant` on a full water block: 128 attempts, attempt `j` walking `j / 16` random
//! steps (stopped by a full collision block) and growing seagrass, or in a biome of
//! `#produces_corals_from_bonemeal` a wall coral on the clicked side (first attempt only) or,
//! one time in four, a random block of `#underwater_bonemeals`, where it survives in full
//! water; an attempt landing on seagrass with water above makes it tall one time in ten. It
//! always uses one bone meal.
//!
//! # Paper's capture
//!
//! Paper runs both uses with `captureTreeGeneration` ([`crate::world::tree_capture`]): the
//! writes are recorded while the bone meal works and set afterwards, in order, with Paper's
//! second notification at the used-on height. The level event goes out before the recorded
//! writes are set.
//!
//! # Targets
//!
//! | Block (class) | Valid when | Grows into |
//! |---|---|---|
//! | crops (wheat, carrots, potatoes, beetroots, torchflower crops) | below the maximum age | age + `nextInt(2, 5)` (beetroots a third of it, torchflower crops 1), flags 2 |
//! | stems | below age 7 | age + `nextInt(2, 5)` (flags 2); at 7 the random tick (fruit) |
//! | pitcher crops | the lower half could grow | the lower half one age (the upper half from 3) |
//! | cocoa, shelf mushrooms | below their maximum age | age + 1, flags 2 |
//! | sweet berry bushes | below age 3 | age + 1, flags 2 |
//! | bamboo saplings, bamboo | room above (bamboo: a column below 16, top at stage 0) | bamboo above; one or two new tops |
//! | kelp, twisting and weeping vines (heads, bodies) | the head can grow | kelp one head, the vines a 0.826 chain |
//! | cave vines (heads, bodies) | no berries | berries, flags 2 |
//! | saplings, planted propagules (D13) | `TreeGrower.canGrow` and build height; propagules always | roll 0.45: stage 0 → 1 (flags 260), stage 1 the tree ([`sapling::grow_tree`]) |
//! | azaleas | the azalea tree's height + 2 inside the build height, no fluid above | roll 0.45: the azalea tree |
//! | mushrooms, fungi, moss blocks, grass blocks, nylium | see [`feature_plants`] | mushrooms and fungi roll 0.4: a huge mushroom, a huge fungus, vegetation |
//! | hanging propagules | below age 4 | age + 1, flags 2 |
//! | short grass, fern | the tall plant survives, air above | tall grass, large fern (flags 2) |
//! | flower beds (pink petals, wildflowers) | always | one more flower (flags 2); at 4 their item pops out |
//! | small dripleaf | always | a big dripleaf two to five high |
//! | big dripleaf, its stem | room above the leaf | one block higher |
//! | sea pickles | waterlogged on a coral block | pickles on coral blocks around (1 in 6 per spot), itself 4 |
//! | glow lichen | a face can spread | one face spread (random face, random direction), flags 2 |
//! | pale hanging moss | air below the tip | a new tip |
//! | pale moss carpet | a base carpet with a topper | the topper above |
//! | mangrove leaves | air below | a hanging propagule, flags 2 |
//! | seagrass | water above | tall seagrass, flags 2 |
//! | tall flowers | always | their item pops out |
//! | bushes, firefly bushes | a free side where they survive | themselves on a random free side |
//! | short dry grass, tall dry grass | always; a free side for short dry grass | tall dry grass; short dry grass beside |
//! | rooted dirt | air below | hanging roots |
//! | netherrack | sky light passes above, nylium around | that nylium (a coin flip with both) |
//!
//! Items popped by flower beds and tall flowers spawn only while the `block_drops` game rule
//! is on (the positions are drawn either way), from a use or a dispenser.

use plank_data::blocks::BLOCKS;
use plank_data::physics;
use plank_items::{ItemId, ItemStack};
use plank_types::BlockPos;

use super::place_context::{Hand, Hit};
use super::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::blocks::families;
use crate::blocks::families::growth_plants::mossy_carpet_topper;
use crate::blocks::families::state::{
    self, default_of, default_state, dir_name, get, get_bool, get_dir, get_int, has, in_static_tag,
    is_air, is_horizontal, is_water_source, name, same_block, sturdy, with, with_bool, with_dir,
    with_int,
};
use crate::blocks::families::tier2_multiface::can_attach_to;
use crate::blocks::support::is_collision_shape_full_block;
use crate::environment::biome_zoom::biome_at;
use crate::fluids::state::{AMOUNT_FULL, fluid_state};
use crate::growth::{bamboo, berries, crops, feature_plants, growing, sapling};
use crate::loot::pop_resource;
use crate::loot::random::RandomSource;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::tree_capture::{Captured, replay};
use crate::world::{BlockWorld, Direction, fluid_block, relative};

/// Level event of bone meal's particles and sound (`PARTICLES_AND_SOUND_PLANT_GROWTH`).
pub const GROWTH_EVENT: i32 = 1505;
/// The data of [`GROWTH_EVENT`] (the particle count).
pub const GROWTH_EVENT_DATA: i32 = 15;
/// The flags the small dripleaf clears its upper half with (clients, known shape).
const CLEAR_UPPER_FLAGS: UpdateFlags = UpdateFlags(18);
/// A flower bed holds at most this many flowers.
const MAX_FLOWERS: i32 = 4;
/// A sea pickle's bone meal puts a pickle on a spot one time in this many.
const PICKLE_SPOT_ODDS: i32 = 6;
/// A sea pickle grown by bone meal has this many pickles.
const MAX_PICKLES: i32 = 4;
/// `growWaterPlant`'s attempts.
const WATER_ATTEMPTS: i32 = 128;

const WATER: &str = "minecraft:water";
const SEAGRASS: &str = "minecraft:seagrass";
const SHORT_DRY_GRASS: &str = "minecraft:short_dry_grass";
const BIG_DRIPLEAF: &str = "minecraft:big_dripleaf";
const BIG_DRIPLEAF_STEM: &str = "minecraft:big_dripleaf_stem";
const SMALL_DRIPLEAF: &str = "minecraft:small_dripleaf";

/// `Direction.Plane.HORIZONTAL` in iteration order: north, east, south, west.
const PLANE: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// What bone meal does to a block: its `BonemealableBlock` class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Crops, stems, pitcher crops and cocoa ([`crops`]).
    Crop,
    /// Sweet berry bushes ([`berries`]).
    SweetBerry,
    /// Bamboo and bamboo saplings ([`bamboo`]).
    Bamboo,
    /// Heads and bodies of kelp, twisting, weeping and cave vines ([`growing`]).
    Growing,
    /// Saplings and mangrove propagules ([`sapling`]).
    Sapling,
    /// Short grass and fern (`TallGrassBlock`).
    TallGrass,
    /// Pink petals and wildflowers (`FlowerBedBlock`).
    FlowerBed,
    /// Small dripleaf.
    SmallDripleaf,
    /// Big dripleaf (the leaf).
    BigDripleaf,
    /// Big dripleaf stems.
    BigDripleafStem,
    /// Sea pickles.
    SeaPickle,
    /// Glow lichen.
    GlowLichen,
    /// Pale hanging moss.
    HangingMoss,
    /// Pale moss carpets.
    MossyCarpet,
    /// Shelf mushrooms.
    ShelfMushroom,
    /// Mangrove leaves.
    MangroveLeaves,
    /// Seagrass.
    Seagrass,
    /// Sunflowers, lilacs, rose bushes and peonies (`TallFlowerBlock`).
    TallFlower,
    /// Bushes, red shrubs and firefly bushes: they spread to a free side.
    SpreadingBush,
    /// Short dry grass.
    ShortDryGrass,
    /// Tall dry grass.
    TallDryGrass,
    /// Rooted dirt.
    RootedDirt,
    /// Netherrack.
    Netherrack,
    /// Brown and red mushrooms: a huge mushroom (M12, [`feature_plants`]).
    Mushroom,
    /// Crimson and warped fungi: a planted huge fungus (M12).
    Fungus,
    /// Azaleas and flowering azaleas: the azalea tree (M12, [`sapling`]).
    Azalea,
    /// Moss and pale moss blocks: a moss patch above (M12).
    MossBlock,
    /// Grass blocks: grass and flowers around (M12).
    Grass,
    /// Crimson and warped nylium: nether vegetation above (M12).
    Nylium,
}

/// The bone meal class of `state`'s block (from the probe's class), `None` for blocks bone
/// meal does nothing to.
pub fn target(state: u16) -> Option<Target> {
    let class = physics::block_of_state(state).map_or("", |block| block.class);
    Some(match class {
        "CropBlock"
        | "CarrotBlock"
        | "PotatoBlock"
        | "BeetrootBlock"
        | "TorchflowerCropBlock"
        | "StemBlock"
        | "PitcherCropBlock"
        | "CocoaBlock" => Target::Crop,
        "SweetBerryBushBlock" => Target::SweetBerry,
        "BambooStalkBlock" | "BambooSaplingBlock" => Target::Bamboo,
        "KelpBlock"
        | "KelpPlantBlock"
        | "TwistingVinesBlock"
        | "TwistingVinesPlantBlock"
        | "WeepingVinesBlock"
        | "WeepingVinesPlantBlock"
        | "CaveVinesBlock"
        | "CaveVinesPlantBlock" => Target::Growing,
        "SaplingBlock" | "MangrovePropaguleBlock" => Target::Sapling,
        "TallGrassBlock" => Target::TallGrass,
        "FlowerBedBlock" => Target::FlowerBed,
        "SmallDripleafBlock" => Target::SmallDripleaf,
        "BigDripleafBlock" => Target::BigDripleaf,
        "BigDripleafStemBlock" => Target::BigDripleafStem,
        "SeaPickleBlock" => Target::SeaPickle,
        "GlowLichenBlock" => Target::GlowLichen,
        "HangingMossBlock" => Target::HangingMoss,
        "MossyCarpetBlock" => Target::MossyCarpet,
        "ShelfMushroomBlock" => Target::ShelfMushroom,
        "MangroveLeavesBlock" => Target::MangroveLeaves,
        "SeagrassBlock" => Target::Seagrass,
        "TallFlowerBlock" => Target::TallFlower,
        "BushBlock" | "FireflyBushBlock" => Target::SpreadingBush,
        "ShortDryGrassBlock" => Target::ShortDryGrass,
        "TallDryGrassBlock" => Target::TallDryGrass,
        "RootedDirtBlock" => Target::RootedDirt,
        "NetherrackBlock" => Target::Netherrack,
        "MushroomBlock" => Target::Mushroom,
        "NetherFungusBlock" => Target::Fungus,
        "AzaleaBlock" => Target::Azalea,
        "BonemealableFeaturePlacerBlock" => Target::MossBlock,
        "GrassBlock" => Target::Grass,
        "NyliumBlock" => Target::Nylium,
        _ => return None,
    })
}

// --- The item -------------------------------------------------------------------------------

/// `BoneMealItem.useOn` under Paper's capture; `None` when nothing was done (the click
/// passes). See the module documentation.
pub fn use_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = hand;
    let pos = hit.pos;
    let mut capture = Captured::new(world);
    let result = if grow_crop(&mut capture, stack, pos) {
        growth_event(&mut capture, pos);
        Some(InteractionResult::Success(SwingSource::Server))
    } else {
        let front = relative(pos, hit.face);
        let sturdy_face = sturdy(capture.state(pos), hit.face);
        if sturdy_face && grow_water_plant(&mut capture, stack, front, Some(hit.face)) {
            growth_event(&mut capture, front);
            Some(InteractionResult::Success(SwingSource::Client))
        } else {
            None
        }
    };
    let entries = capture.finish();
    replay(world, entries, pos);
    if result.is_some() {
        // `BoneMealItem.useOn` on success (both branches): `causeUseVibration` with the
        // finish event at the player. Paper guards a missing player; this path always
        // has one (the dispenser's meal goes through [`dispense`] and posts nothing).
        let placer = context.placer;
        crate::inventory::use_state::cause_use_vibration(
            world,
            crate::entity::EntityRef::Player(placer.entity_id),
            placer.feet,
            placer.mode == plank_types::GameMode::Spectator,
            placer.secondary_use,
            stack,
            crate::world::game_event::GameEvent::ITEM_INTERACT_FINISH,
        );
    }
    result.map(UseOutcome::of)
}

/// The dispenser's bone meal (an optional behaviour) on the block at `target`, under Paper's
/// capture: `growCrop`, else `growWaterPlant` without a face, and level event 1505 at
/// `target` when one of them worked. Returns whether one did (the dispenser's 1000, else
/// 1001).
pub fn dispense(world: &mut dyn BlockWorld, target: BlockPos, stack: &mut ItemStack) -> bool {
    let mut capture = Captured::new(world);
    let grown = grow_crop(&mut capture, stack, target)
        || grow_water_plant(&mut capture, stack, target, None);
    if grown {
        growth_event(&mut capture, target);
    }
    let entries = capture.finish();
    replay(world, entries, target);
    grown
}

/// `BoneMealItem.growCrop`: on a valid target one bone meal is used and, when the success
/// roll passes, the target grows. Returns whether the block was a valid target.
pub fn grow_crop(world: &mut dyn BlockWorld, stack: &mut ItemStack, pos: BlockPos) -> bool {
    let state = world.state(pos);
    if !is_valid_target(world, state, pos) {
        return false;
    }
    if is_success(world, state) {
        perform(world, state, pos);
    }
    stack.shrink(1);
    true
}

/// `BoneMealItem.growWaterPlant` at `pos` (see the module documentation); `face` is the
/// clicked face (`None` from a dispenser). Returns whether `pos` was full water (one bone
/// meal used).
pub fn grow_water_plant(
    world: &mut dyn BlockWorld,
    stack: &mut ItemStack,
    pos: BlockPos,
    face: Option<Direction>,
) -> bool {
    if !is_full_water_block(world.state(pos)) {
        return false;
    }
    for attempt in 0..WATER_ATTEMPTS {
        water_plant_attempt(world, pos, face, attempt);
    }
    stack.shrink(1);
    true
}

/// One attempt of `growWaterPlant`.
fn water_plant_attempt(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    face: Option<Direction>,
    attempt: i32,
) {
    let Some(seagrass) = plank_data::default_state!(SEAGRASS) else {
        return;
    };
    let mut at = pos;
    for _ in 0..attempt / 16 {
        let random = &mut world.context().random;
        let dx = random.next_int_bounded(3) - 1;
        let dy = (random.next_int_bounded(3) - 1) * random.next_int_bounded(3) / 2;
        let dz = random.next_int_bounded(3) - 1;
        at = BlockPos::new(at.x + dx, at.y + dy, at.z + dz);
        if is_collision_shape_full_block(world.state(at)) {
            return;
        }
    }
    let mut grow = seagrass;
    if biome_in_tag(
        biome_at(world.as_dyn(), at),
        "minecraft:produces_corals_from_bonemeal",
    ) {
        match face {
            Some(face) if attempt == 0 && is_horizontal(face) => {
                grow = random_tag_block(world, "minecraft:wall_corals").unwrap_or(seagrass);
                if has(grow, "facing") {
                    grow = with_dir(grow, "facing", face);
                }
            }
            _ => {
                if world.context().random.next_int_bounded(4) == 0 {
                    grow = random_tag_block(world, "minecraft:underwater_bonemeals")
                        .unwrap_or(seagrass);
                }
            }
        }
    }
    if in_static_tag(grow, "minecraft:wall_corals") && has(grow, "facing") {
        let mut turns = 0;
        while !families::can_survive(world.as_dyn(), grow, at) && turns < 4 {
            let index = world.context().random.next_int_bounded(4);
            grow = with_dir(grow, "facing", PLANE[usize::try_from(index).unwrap_or(0)]);
            turns += 1;
        }
    }
    if !families::can_survive(world.as_dyn(), grow, at) {
        return;
    }
    let existing = world.state(at);
    if is_full_water_block(existing) {
        world.set_block_default(at, grow, UpdateFlags::ALL);
    } else if name(existing) == SEAGRASS
        && seagrass_valid(world.as_dyn(), at)
        && world.context().random.next_int_bounded(10) == 0
    {
        seagrass_perform(world, at);
    }
}

/// The water block (`is(Blocks.WATER)`) with a full fluid (a source or falling water).
fn is_full_water_block(state: u16) -> bool {
    name(state) == WATER && fluid_state(state).amount == AMOUNT_FULL
}

/// Whether biome `biome` (a `minecraft:worldgen/biome` id) is in biome tag `tag`.
fn biome_in_tag(biome: u32, tag: &str) -> bool {
    plank_data::tags::registry_tag("minecraft:worldgen/biome", tag)
        .is_some_and(|tag| tag.contains(biome))
}

/// `Registry.getRandomElementOf(tag, level random)`: the default state of one block of the
/// block tag `tag`, picked with `nextInt(size)` (`None`, without a draw, for an empty tag).
fn random_tag_block(world: &mut dyn BlockWorld, tag: &str) -> Option<u16> {
    let ids = plank_data::tags::registry_tag("minecraft:block", tag)?.ids;
    let size = i32::try_from(ids.len()).ok().filter(|size| *size > 0)?;
    let index = usize::try_from(world.context().random.next_int_bounded(size)).ok()?;
    let id = usize::try_from(*ids.get(index)?).ok()?;
    BLOCKS.get(id).map(|block| block.default_state)
}

/// Level event 1505 at `pos`, for the players around it.
fn growth_event(world: &mut dyn BlockWorld, pos: BlockPos) {
    world.context().events.push(WorldEvent::LevelEvent {
        event: GROWTH_EVENT,
        pos,
        data: GROWTH_EVENT_DATA,
        global: false,
        except: None,
    });
}

// --- BonemealableBlock ----------------------------------------------------------------------

/// `isValidBonemealTarget` of `state` at `pos`. Saplings draw from the level random here
/// (`TreeGrower.canGrow`), hence the mutable world.
pub fn is_valid_target(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let Some(target) = target(state) else {
        return false;
    };
    if target == Target::Sapling {
        return sapling::is_valid_bonemeal_target(world, state, pos);
    }
    let world = world.as_dyn();
    let below = relative(pos, Direction::Down);
    let above = relative(pos, Direction::Up);
    match target {
        Target::Crop => crops::is_valid_bonemeal_target(world, state, pos),
        Target::SweetBerry => berries::is_valid_bonemeal_target(state),
        Target::Bamboo => bamboo::is_valid_bonemeal_target(world, state, pos),
        Target::Growing => growing::is_valid_bonemeal_target(world, state, pos),
        Target::TallGrass => tall_plant(state).is_some_and(|tall| {
            families::can_survive(world, tall, pos)
                && is_air(world.state(above))
                && inside_build_height(world, above.y)
        }),
        Target::SmallDripleaf => {
            plank_data::game_data::current() != plank_data::GameVersion::V26_4
                || small_dripleaf_has_other_half(world, state, pos)
        }
        Target::FlowerBed | Target::TallFlower | Target::ShortDryGrass => true,
        Target::BigDripleaf => big_dripleaf_room(world, above),
        Target::BigDripleafStem => dripleaf_head(world, state, pos)
            .is_some_and(|head| big_dripleaf_room(world, relative(head, Direction::Up))),
        Target::SeaPickle => {
            get_bool(state, "waterlogged")
                && in_static_tag(world.state(below), "minecraft:coral_blocks")
        }
        Target::GlowLichen => lichen_valid(world, state, pos),
        Target::HangingMoss => {
            let grow = relative(moss_tip(world, state, pos), Direction::Down);
            is_air(world.state(grow)) && inside_build_height(world, grow.y)
        }
        Target::MossyCarpet => {
            get_bool(state, "bottom") && mossy_carpet_topper(world, pos).is_some()
        }
        Target::ShelfMushroom => get_int(state, "age").is_some_and(|age| age < 1),
        Target::MangroveLeaves => is_air(world.state(below)),
        Target::Seagrass => seagrass_valid(world, pos),
        Target::SpreadingBush => spread_target(world, pos, default_state(state), PLANE).is_some(),
        Target::TallDryGrass => plank_data::default_state!(SHORT_DRY_GRASS)
            .is_some_and(|short| spread_target(world, pos, short, PLANE).is_some()),
        Target::RootedDirt => is_air(world.state(below)) && inside_build_height(world, below.y),
        Target::Netherrack => {
            propagates_skylight_down(world.state(above)) && nylium_around(world, pos).any
        }
        Target::Mushroom => feature_plants::mushroom_valid(world, state, pos),
        Target::Fungus => feature_plants::fungus_valid(world, state, pos),
        Target::Azalea => sapling::azalea_valid(world, pos),
        Target::MossBlock => feature_plants::moss_valid(world, pos),
        Target::Grass | Target::Nylium => feature_plants::spreader_valid(world, pos),
        Target::Sapling => false,
    }
}

/// `isBonemealSuccess`: saplings, planted propagules and azaleas roll 0.45 on the level
/// random, mushrooms and fungi 0.4; every other target succeeds.
pub fn is_success(world: &mut dyn BlockWorld, state: u16) -> bool {
    match target(state) {
        Some(Target::Sapling | Target::Azalea) => sapling::is_bonemeal_success(world, state),
        Some(Target::Mushroom | Target::Fungus) => feature_plants::roll(world),
        _ => true,
    }
}

/// `performBonemeal` of `state` at `pos` (see the module documentation's table), drawing
/// from the level random.
pub fn perform(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let Some(target) = target(state) else {
        return;
    };
    let below = relative(pos, Direction::Down);
    let above = relative(pos, Direction::Up);
    match target {
        Target::Crop => crops::perform_bonemeal(world, state, pos),
        Target::SweetBerry => berries::perform_bonemeal(world, state, pos),
        Target::Bamboo => bamboo::perform_bonemeal(world, state, pos),
        Target::Growing => growing::perform_bonemeal(world, state, pos),
        Target::Sapling | Target::Azalea => sapling::perform_bonemeal(world, state, pos),
        Target::TallGrass => {
            if let Some(tall) = tall_plant(state) {
                place_double(world, tall, pos, UpdateFlags::CLIENTS);
            }
        }
        Target::FlowerBed => {
            let amount = get_int(state, "flower_amount").unwrap_or(MAX_FLOWERS);
            if amount < MAX_FLOWERS {
                let more = with_int(state, "flower_amount", amount + 1);
                world.set_block_default(pos, more, UpdateFlags::CLIENTS);
            } else {
                pop_item(world, state, pos);
            }
        }
        Target::SmallDripleaf => small_dripleaf_perform(world, state, pos),
        Target::BigDripleaf => {
            if big_dripleaf_room(world.as_dyn(), above) {
                let facing = get_dir(state, "facing").unwrap_or(Direction::North);
                place_dripleaf_part(world, BIG_DRIPLEAF_STEM, pos, facing);
                place_dripleaf_part(world, BIG_DRIPLEAF, above, facing);
            }
        }
        Target::BigDripleafStem => {
            if let Some(head) = dripleaf_head(world.as_dyn(), state, pos) {
                let facing = get_dir(state, "facing").unwrap_or(Direction::North);
                place_dripleaf_part(world, BIG_DRIPLEAF_STEM, head, facing);
                place_dripleaf_part(world, BIG_DRIPLEAF, relative(head, Direction::Up), facing);
            }
        }
        Target::SeaPickle => sea_pickle_perform(world, state, pos),
        Target::GlowLichen => lichen_perform(world, state, pos),
        Target::HangingMoss => {
            let grow = relative(moss_tip(world.as_dyn(), state, pos), Direction::Down);
            if is_air(world.state(grow)) {
                world.set_block_default(grow, with_bool(state, "tip", true), UpdateFlags::ALL);
            }
        }
        Target::MossyCarpet => {
            if let Some(topper) = mossy_carpet_topper(world.as_dyn(), pos) {
                world.set_block_default(above, topper, UpdateFlags::ALL);
            }
        }
        Target::ShelfMushroom => {
            let age = get_int(state, "age").unwrap_or(0);
            world.set_block_default(pos, with_int(state, "age", age + 1), UpdateFlags::CLIENTS);
        }
        Target::MangroveLeaves => {
            if let Some(propagule) = plank_data::default_state!("minecraft:mangrove_propagule") {
                let hanging = with_int(with_bool(propagule, "hanging", true), "age", 0);
                world.set_block_default(below, hanging, UpdateFlags::CLIENTS);
            }
        }
        Target::Seagrass => seagrass_perform(world, pos),
        Target::TallFlower => pop_item(world, state, pos),
        Target::SpreadingBush => spread(world, pos, default_state(state)),
        Target::ShortDryGrass => {
            if let Some(tall) = plank_data::default_state!("minecraft:tall_dry_grass") {
                world.set_block_default(pos, tall, UpdateFlags::ALL);
            }
        }
        Target::TallDryGrass => {
            if let Some(short) = plank_data::default_state!(SHORT_DRY_GRASS) {
                spread(world, pos, short);
            }
        }
        Target::RootedDirt => {
            if let Some(roots) = plank_data::default_state!("minecraft:hanging_roots") {
                world.set_block_default(below, roots, UpdateFlags::ALL);
            }
        }
        Target::Netherrack => netherrack_perform(world, pos),
        Target::Mushroom => {
            feature_plants::grow_mushroom(world, state, pos);
        }
        Target::Fungus => feature_plants::fungus_perform(world, state, pos),
        Target::MossBlock => feature_plants::moss_perform(world, state, pos),
        Target::Grass => feature_plants::grass_perform(world, state, pos),
        Target::Nylium => feature_plants::nylium_perform(world, pos),
    }
}

/// Whether `y` is inside the build height (`isInsideBuildHeight`).
fn inside_build_height(world: &dyn BlockWorld, y: i32) -> bool {
    (world.min_y()..world.min_y() + world.height()).contains(&y)
}

/// `Block.popResource(level, pos, new ItemStack(block))`: one of the block's item, the
/// position drawn from the level random.
fn pop_item(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let stack = ItemId::from_name(name(state)).map_or(ItemStack::EMPTY, |id| ItemStack::of(id, 1));
    let block_drops = world.context_ref().rules.block_drops;
    if let Some(event) = pop_resource(&mut world.context().random, pos, stack, block_drops) {
        world.context().events.push(event);
    }
}

/// The tall plant short grass and ferns grow into (`TallGrassBlock.getGrownBlock`).
fn tall_plant(state: u16) -> Option<u16> {
    default_of(if name(state) == "minecraft:fern" {
        "minecraft:large_fern"
    } else {
        "minecraft:tall_grass"
    })
}

/// `DoublePlantBlock.placeAt`: the lower half at `pos`, then the upper half above, each
/// waterlogged where water is when the block has the property.
fn place_double(world: &mut dyn BlockWorld, plant: u16, pos: BlockPos, flags: UpdateFlags) {
    let above = relative(pos, Direction::Up);
    for (at, half) in [(pos, "lower"), (above, "upper")] {
        let mut part = with(plant, "half", half);
        if has(part, "waterlogged") {
            part = with_bool(part, "waterlogged", state::is_water(world.state(at)));
        }
        world.set_block_default(at, part, flags);
    }
}

/// `SeagrassBlock.isValidBonemealTarget`: the water block above.
fn seagrass_valid(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    name(world.state(relative(pos, Direction::Up))) == WATER
}

/// `SeagrassBlock.performBonemeal`: tall seagrass, the lower then the upper half, flags 2.
fn seagrass_perform(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(lower) =
        plank_data::default_state!("minecraft:tall_seagrass").map(|s| with(s, "half", "lower"))
    else {
        return;
    };
    world.set_block_default(pos, lower, UpdateFlags::CLIENTS);
    world.set_block_default(
        relative(pos, Direction::Up),
        with(lower, "half", "upper"),
        UpdateFlags::CLIENTS,
    );
}

/// `BigDripleafBlock.canPlaceAt`: inside the build height, on air, water or a small
/// dripleaf.
fn big_dripleaf_room(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let existing = world.state(pos);
    inside_build_height(world, pos.y)
        && (is_air(existing) || matches!(name(existing), WATER | SMALL_DRIPLEAF))
}

/// The big dripleaf the run of stems above `pos` ends in (`getTopConnectedBlock`).
fn dripleaf_head(world: &dyn BlockWorld, stem: u16, pos: BlockPos) -> Option<BlockPos> {
    let mut forward = relative(pos, Direction::Up);
    while same_block(world.state(forward), stem) {
        forward = relative(forward, Direction::Up);
    }
    (name(world.state(forward)) == BIG_DRIPLEAF).then_some(forward)
}

/// `BigDripleafStemBlock.place` and `BigDripleafBlock.place`: `block` (a stem or the leaf)
/// facing `facing`, waterlogged in a water source, `setBlockAndUpdate`.
fn place_dripleaf_part(world: &mut dyn BlockWorld, block: &str, pos: BlockPos, facing: Direction) {
    let Some(part) = default_of(block) else {
        return;
    };
    let waterlogged = is_water_source(world.state(pos));
    let part = with_dir(
        with_bool(part, "waterlogged", waterlogged),
        "facing",
        facing,
    );
    world.set_block_default(pos, part, UpdateFlags::ALL);
}

/// `SmallDripleafBlock.performBonemeal`: from the lower half (an upper half passes it down),
/// the upper half becomes its fluid's block (flags 18), then
/// `BigDripleafBlock.placeWithRandomHeight`: a height of `nextInt(2, 5)` cut where the column
/// meets something other than air, water or small dripleaf, stems up to the leaf at the top.
fn small_dripleaf_perform(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    // 26.4 checks the other half first (`isValidBonemealTarget`'s rule); 26.3 acts on the
    // lower half alone.
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4
        && !small_dripleaf_has_other_half(world, state, pos)
    {
        return;
    }
    let (state, pos) = if get(state, "half") == Some("lower") {
        (state, pos)
    } else {
        let below = relative(pos, Direction::Down);
        (world.state(below), below)
    };
    if name(state) != SMALL_DRIPLEAF || get(state, "half") != Some("lower") {
        return;
    }
    let above = relative(pos, Direction::Up);
    let cleared = fluid_block(world.state(above));
    world.set_block_default(above, cleared, CLEAR_UPPER_FLAGS);
    let facing = get_dir(state, "facing").unwrap_or(Direction::North);
    let desired = world.context().random.next_int_in_range(2, 5);
    let mut height = 0;
    while height < desired
        && big_dripleaf_room(world.as_dyn(), BlockPos::new(pos.x, pos.y + height, pos.z))
    {
        height += 1;
    }
    let leaf_y = pos.y + height - 1;
    let mut at = pos;
    while at.y < leaf_y {
        place_dripleaf_part(world, BIG_DRIPLEAF_STEM, at, facing);
        at = relative(at, Direction::Up);
    }
    place_dripleaf_part(world, BIG_DRIPLEAF, at, facing);
}

/// `SmallDripleafBlock.hasOtherHalf`: the block in the other half's position is this block in
/// the opposite half.
fn small_dripleaf_has_other_half(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let (dir, other) = match get(state, "half") {
        Some("lower") => (Direction::Up, "upper"),
        Some("upper") => (Direction::Down, "lower"),
        _ => return false,
    };
    let other_state = world.state(relative(pos, dir));
    name(other_state) == SMALL_DRIPLEAF && get(other_state, "half") == Some(other)
}

/// `SeaPickleBlock.performBonemeal`: over a diamond five blocks wide around the pickle, at
/// its height and one below, each spot but its own draws `nextInt(6)`; on 0, a water block on
/// a coral block gets a sea pickle with `nextInt(4) + 1` pickles (`setBlockAndUpdate`). Then
/// the pickle itself has 4 (flags 2).
fn sea_pickle_perform(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let Some(pickle) = plank_data::default_state!("minecraft:sea_pickle") else {
        return;
    };
    let mut z_span = 1;
    let mut z_offset = 0;
    for x in 0..5 {
        for z in 0..z_span {
            for y in pos.y - 1..=pos.y {
                let spot = BlockPos::new(pos.x - 2 + x, y, pos.z - z_offset + z);
                if spot == pos || world.context().random.next_int_bounded(PICKLE_SPOT_ODDS) != 0 {
                    continue;
                }
                if name(world.state(spot)) != WATER {
                    continue;
                }
                let soil = world.state(relative(spot, Direction::Down));
                if in_static_tag(soil, "minecraft:coral_blocks") {
                    let pickles = world.context().random.next_int_bounded(4) + 1;
                    let grown = with_int(pickle, "pickles", pickles);
                    world.set_block_default(spot, grown, UpdateFlags::ALL);
                }
            }
        }
        if x < 2 {
            z_span += 2;
            z_offset += 1;
        } else {
            z_span -= 2;
            z_offset -= 1;
        }
    }
    world.set_block_default(
        pos,
        with_int(state, "pickles", MAX_PICKLES),
        UpdateFlags::CLIENTS,
    );
}

/// `HangingMossBlock.getTip`: the lowest block of the run of `moss` from `pos` down.
fn moss_tip(world: &dyn BlockWorld, moss: u16, pos: BlockPos) -> BlockPos {
    let mut tip = pos;
    while same_block(world.state(relative(tip, Direction::Down)), moss) {
        tip = relative(tip, Direction::Down);
    }
    tip
}

/// `BonemealableBlock.getSpreadableNeighbourPos`: the first side, in `order`, that is air
/// and where `place` survives.
fn spread_target(
    world: &dyn BlockWorld,
    pos: BlockPos,
    place: u16,
    order: [Direction; 4],
) -> Option<BlockPos> {
    order
        .into_iter()
        .map(|direction| relative(pos, direction))
        .find(|&side| is_air(world.state(side)) && families::can_survive(world, place, side))
}

/// `findSpreadableNeighbourPos` (the sides shuffled with the level random), then
/// `setBlockAndUpdate` of `place` there.
fn spread(world: &mut dyn BlockWorld, pos: BlockPos, place: u16) {
    let order = shuffled(PLANE, &mut world.context().random);
    if let Some(side) = spread_target(world.as_dyn(), pos, place, order) {
        world.set_block_default(side, place, UpdateFlags::ALL);
    }
}

/// `Util.shuffle`: from the end, each position `i - 1` swapped with `nextInt(i)`, for `i`
/// from the length down to 2.
fn shuffled<const N: usize>(
    mut items: [Direction; N],
    random: &mut dyn RandomSource,
) -> [Direction; N] {
    for size in (2..=N).rev() {
        let bound = i32::try_from(size).unwrap_or(i32::MAX);
        let swap = usize::try_from(random.next_int_bounded(bound)).unwrap_or(0);
        items.swap(size - 1, swap);
    }
    items
}

/// Whether sky light passes `state` straight down (`propagatesSkylightDown`).
fn propagates_skylight_down(state: u16) -> bool {
    plank_data::light::properties(state)
        .is_some_and(|light| light.flags & plank_data::light::PROPAGATES_SKYLIGHT_DOWN != 0)
}

/// The nylium in the 3×3×3 box around a netherrack block.
#[derive(Debug, Clone, Copy, Default)]
struct Nylium {
    /// Any block of `#nylium`.
    any: bool,
    /// Warped nylium.
    warped: bool,
    /// Crimson nylium.
    crimson: bool,
}

/// `findBlocksIn(pos - (1, 1, 1), pos + (1, 1, 1))` filtered to `#nylium`.
fn nylium_around(world: &dyn BlockWorld, pos: BlockPos) -> Nylium {
    let mut found = Nylium::default();
    for dy in -1..=1 {
        for dz in -1..=1 {
            for dx in -1..=1 {
                let state = world.state(BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz));
                if !in_static_tag(state, "minecraft:nylium") {
                    continue;
                }
                found.any = true;
                match name(state) {
                    "minecraft:warped_nylium" => found.warped = true,
                    "minecraft:crimson_nylium" => found.crimson = true,
                    _ => {}
                }
            }
        }
    }
    found
}

/// `NetherrackBlock.performBonemeal`: the nylium found around (a `nextBoolean` of the level
/// random between warped and crimson when both are), `setBlockAndUpdate`.
fn netherrack_perform(world: &mut dyn BlockWorld, pos: BlockPos) {
    let found = nylium_around(world.as_dyn(), pos);
    let warped = match (found.warped, found.crimson) {
        (true, true) => world.context().random.next(1) != 0,
        (true, false) => true,
        (false, true) => false,
        (false, false) => return,
    };
    let block = if warped {
        "minecraft:warped_nylium"
    } else {
        "minecraft:crimson_nylium"
    };
    if let Some(nylium) = default_of(block) {
        world.set_block_default(pos, nylium, UpdateFlags::ALL);
    }
}

// --- Glow lichen (`MultifaceSpreader` with the default configuration) ----------------------

/// Whether `state` (glow lichen) has the face towards `face`.
fn has_face(state: u16, face: Direction) -> bool {
    get_bool(state, dir_name(face))
}

/// The axis of `direction` (0 x, 1 y, 2 z).
const fn axis(direction: Direction) -> u8 {
    match direction {
        Direction::West | Direction::East => 0,
        Direction::Down | Direction::Up => 1,
        Direction::North | Direction::South => 2,
    }
}

/// `MultifaceSpreader.getSpreadFromFaceTowardDirection` with `canSpreadInto`: from the face
/// `from` of the lichen at `pos` towards `toward` (on another axis, a face the lichen lacks),
/// the first of its own block's face `toward`, the neighbour's face `from` and the face
/// around the corner that can take lichen.
fn lichen_spread(
    world: &dyn BlockWorld,
    lichen: u16,
    pos: BlockPos,
    from: Direction,
    toward: Direction,
) -> Option<(BlockPos, Direction)> {
    if axis(from) == axis(toward) || !has_face(lichen, from) || has_face(lichen, toward) {
        return None;
    }
    let side = relative(pos, toward);
    [
        (pos, toward),
        (side, from),
        (relative(side, from), toward.opposite()),
    ]
    .into_iter()
    .find(|&(at, face)| {
        let existing = world.state(at);
        let replaceable = is_air(existing)
            || same_block(existing, lichen)
            || (name(existing) == WATER && fluid_state(existing).is_source());
        replaceable && lichen_placeable(world, lichen, existing, at, face)
    })
}

/// `MultifaceBlock.isValidStateForPlacement` (glow lichen takes every face): the face is not
/// set yet and the block behind it can carry lichen.
fn lichen_placeable(
    world: &dyn BlockWorld,
    lichen: u16,
    existing: u16,
    at: BlockPos,
    face: Direction,
) -> bool {
    !(same_block(existing, lichen) && has_face(existing, face))
        && can_attach_to(world.state(relative(at, face)), face)
}

/// `GlowLichenBlock.isValidBonemealTarget`: some face can spread somewhere.
fn lichen_valid(world: &dyn BlockWorld, lichen: u16, pos: BlockPos) -> bool {
    Direction::ALL.into_iter().any(|face| {
        Direction::ALL
            .into_iter()
            .any(|toward| lichen_spread(world, lichen, pos, face.opposite(), toward).is_some())
    })
}

/// `spreadFromRandomFaceTowardRandomDirection`: the faces shuffled; for each face the lichen
/// has, the directions shuffled (lazily, face by face), and the first spread that places a
/// face (`getStateForPlacement` on the block there, flags 2) ends it.
fn lichen_perform(world: &mut dyn BlockWorld, lichen: u16, pos: BlockPos) {
    let faces = shuffled(Direction::ALL, &mut world.context().random);
    for from in faces {
        if !has_face(lichen, from) {
            continue;
        }
        let towards = shuffled(Direction::ALL, &mut world.context().random);
        for toward in towards {
            let Some((at, face)) = lichen_spread(world.as_dyn(), lichen, pos, from, toward) else {
                continue;
            };
            let existing = world.state(at);
            let base = if same_block(existing, lichen) {
                existing
            } else if is_water_source(existing) {
                with_bool(default_state(lichen), "waterlogged", true)
            } else {
                default_state(lichen)
            };
            let spread = with_bool(base, dir_name(face), true);
            if world.set_block_default(at, spread, UpdateFlags::CLIENTS) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests;
