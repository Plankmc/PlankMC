//! `simple_block`: one state from a provider, if it survives at the origin. Double plants also
//! take the block above, the pale moss carpet grows its side and top layers, and the feature
//! may schedule a tick for the placed block.

use serde_json::{Map, Value};

use plank_game::blocks::families::tier2_multiface::can_attach_to;
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::super::level::{FeatureLevel, UPDATE_CLIENTS, offset, step};
use super::super::provider::{BlockStateProvider, property, with_property};
use super::super::{FeatureContext, FeatureError, Placer};
use super::{HORIZONTAL, bool_or, fluid_key, is_air, is_water_fluid, name, state_provider};
use crate::random::Random;

/// A compiled `simple_block` feature.
#[derive(Debug)]
pub(super) struct SimpleBlock {
    to_place: BlockStateProvider,
    schedule_tick: bool,
}

impl SimpleBlock {
    pub(super) fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        Ok(Self {
            to_place: state_provider(object, "to_place")?,
            schedule_tick: bool_or(object, "schedule_tick", false)?,
        })
    }
}

impl Placer for SimpleBlock {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        let Some(state) = self.to_place.optional_state(level, random, origin) else {
            return false;
        };
        if !level.can_survive(state, origin) {
            return false;
        }
        if is_double_plant(state) {
            let above = level.block(offset(origin, 0, 1, 0));
            if !is_air(above)
                && (fluid_key(state) != fluid_key(above)
                    || !super::super::predicate::is_replaceable(above))
            {
                return false;
            }
            place_double_plant(level, state, origin, UPDATE_CLIENTS);
        } else if name(state) == PALE_MOSS_CARPET {
            place_mossy_carpet(level, origin, UPDATE_CLIENTS, random);
        } else {
            level.set_block(origin, state, UPDATE_CLIENTS);
        }
        if self.schedule_tick {
            let placed = level.block(origin);
            let block = super::super::blockset::block_index(placed);
            level.schedule_block_tick(origin, block, 1);
        }
        true
    }
}

/// Whether the block of `state` is a `DoublePlantBlock` (or one of its subclasses).
pub(super) fn is_double_plant(state: u16) -> bool {
    matches!(
        name(state),
        "minecraft:tall_seagrass"
            | "minecraft:sunflower"
            | "minecraft:lilac"
            | "minecraft:rose_bush"
            | "minecraft:peony"
            | "minecraft:tall_grass"
            | "minecraft:large_fern"
            | "minecraft:pitcher_crop"
            | "minecraft:pitcher_plant"
            | "minecraft:small_dripleaf"
    )
}

/// `DoublePlantBlock.placeAt`: the lower half at `pos`, the upper half above, each
/// waterlogged when it has the property and stands in water.
pub(super) fn place_double_plant(
    level: &mut FeatureLevel<'_>,
    state: u16,
    pos: BlockPos,
    flags: u32,
) {
    let upper_pos = offset(pos, 0, 1, 0);
    let lower = copy_waterlogged(level, pos, with_property(state, "half", "lower"));
    level.set_block(pos, lower, flags);
    let upper = copy_waterlogged(level, upper_pos, with_property(state, "half", "upper"));
    level.set_block(upper_pos, upper, flags);
}

/// `DoublePlantBlock.copyWaterloggedFrom`.
fn copy_waterlogged(level: &FeatureLevel<'_>, pos: BlockPos, state: u16) -> u16 {
    if property(state, "waterlogged").is_some() {
        let water = is_water_fluid(level.block(pos));
        with_property(state, "waterlogged", if water { "true" } else { "false" })
    } else {
        state
    }
}

const PALE_MOSS_CARPET: &str = "minecraft:pale_moss_carpet";

fn side_name(direction: Direction) -> &'static str {
    super::face_name(direction)
}

fn get(state: u16, name: &str) -> &'static str {
    property(state, name).unwrap_or("")
}

/// `MossyCarpetBlock.placeAt(level, pos, level.getRandom())`: a base carpet with its
/// sides against walls, then, when one fits, a topper above whose sides each pass a
/// coin flip of that random — the placement's own `random` in a recording (live)
/// placement, the region random while generating.
pub(super) fn place_mossy_carpet(
    level: &mut FeatureLevel<'_>,
    pos: BlockPos,
    flags: u32,
    random: &mut Random,
) {
    let simple = super::default_state(PALE_MOSS_CARPET);
    let adjusted = mossy_updated(level, simple, pos, true);
    level.set_block(pos, adjusted, flags);
    let topper = if level.records_writes() {
        mossy_topper(level, pos, random)
    } else {
        let mut region = std::mem::replace(level.region_random(), Random::legacy(0));
        let topper = mossy_topper(level, pos, &mut region);
        *level.region_random() = region;
        topper
    };
    if !is_air(topper) {
        level.set_block(offset(pos, 0, 1, 0), topper, flags);
        let bottom = mossy_updated(level, adjusted, pos, true);
        level.set_block(pos, bottom, flags);
    }
}

fn is_mossy_carpet(state: u16) -> bool {
    name(state) == PALE_MOSS_CARPET
}

/// `MossyCarpetBlock.getUpdatedState`.
fn mossy_updated(
    level: &FeatureLevel<'_>,
    mut state: u16,
    pos: BlockPos,
    create_sides: bool,
) -> u16 {
    let base = get(state, "bottom") == "true";
    let create_sides = create_sides || base;
    let mut above = None;
    let mut below = None;
    for direction in HORIZONTAL {
        let side = side_name(direction);
        // `canSupportAtFace`: never up; otherwise the multiface attachment test.
        let mut value = if can_attach_to(level.block(step(pos, direction)), direction) {
            if create_sides {
                "low"
            } else {
                get(state, side)
            }
        } else {
            "none"
        };
        if value == "low" {
            let above = *above.get_or_insert_with(|| level.block(offset(pos, 0, 1, 0)));
            if is_mossy_carpet(above)
                && get(above, side) != "none"
                && get(above, "bottom") != "true"
            {
                value = "tall";
            }
            if !base {
                let below = *below.get_or_insert_with(|| level.block(offset(pos, 0, -1, 0)));
                if is_mossy_carpet(below) && get(below, side) == "none" {
                    value = "none";
                }
            }
        }
        state = with_property(state, side, value);
    }
    state
}

/// `MossyCarpetBlock.hasFaces`.
fn mossy_has_faces(state: u16) -> bool {
    get(state, "bottom") == "true"
        || HORIZONTAL
            .iter()
            .any(|d| get(state, side_name(*d)) != "none")
}

/// `createTopperWithSideChance(level, pos, random::nextBoolean)` with the region's random.
fn mossy_topper(level: &FeatureLevel<'_>, pos: BlockPos, random: &mut Random) -> u16 {
    let air = super::default_state("minecraft:air");
    let above = offset(pos, 0, 1, 0);
    let previous = level.block(above);
    let carpet_above = is_mossy_carpet(previous);
    if (carpet_above && get(previous, "bottom") == "true")
        || !(carpet_above || super::super::predicate::is_replaceable(previous))
    {
        return air;
    }
    let no_base = with_property(super::default_state(PALE_MOSS_CARPET), "bottom", "false");
    let mut topper = mossy_updated(level, no_base, above, true);
    for direction in HORIZONTAL {
        let side = side_name(direction);
        if get(topper, side) != "none" && !random.next_boolean() {
            topper = with_property(topper, side, "none");
        }
    }
    if mossy_has_faces(topper) && topper != previous {
        topper
    } else {
        air
    }
}

#[cfg(test)]
mod tests {
    use plank_game::loot::random::RandomSource;
    use rustc_hash::FxHashMap;

    use super::*;
    use crate::feature::level::{FeatureLevel, ProtoChunk};

    #[test]
    fn mossy_topper_flips_come_from_the_placement_random() {
        // `MossyCarpetBlock.placeAt(level, pos, level.getRandom())`: in a recording
        // (live) placement the topper's side flips draw from the placement random
        // the caller passes, not from the level's region random.
        plank_mojang::testing::install_registries().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let origin = plank_types::ChunkPos::new(0, 0);
        let mut chunk = plank_world::Chunk::empty(origin, dimension, 0);
        let stone = super::super::default_state("minecraft:stone");
        let pos = BlockPos::new(8, 64, 8);
        // A floor and walls north and east of the carpet and of the cell above it:
        // the topper grows low sides there, each passing one coin flip (north
        // first, then east).
        chunk.set_block(8, 63, 8, stone);
        chunk.set_block(8, 64, 7, stone);
        chunk.set_block(9, 64, 8, stone);
        chunk.set_block(8, 65, 7, stone);
        chunk.set_block(9, 65, 8, stone);
        let mut chunks = FxHashMap::default();
        chunks.insert(origin, ProtoChunk::new(chunk));
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut writes = Vec::new();
        let mut level = FeatureLevel::new(&mut chunks, origin, 1, 63, &fallback).recording(
            &mut writes,
            0,
            Random::legacy(999),
        );
        let mut random = Random::legacy(7);
        place_mossy_carpet(&mut level, pos, UPDATE_CLIENTS, &mut random);

        let mut replay = Random::legacy(7);
        let north_kept = replay.next_boolean();
        let east_kept = replay.next_boolean();
        assert_eq!(random.next_long(), replay.next_long());
        let topper = level.block(offset(pos, 0, 1, 0));
        assert_eq!(
            get(topper, "north"),
            if north_kept { "low" } else { "none" }
        );
        assert_eq!(get(topper, "east"), if east_kept { "low" } else { "none" });
    }
}
