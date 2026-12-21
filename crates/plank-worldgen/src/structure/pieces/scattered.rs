//! Scattered single-piece structures built in code: desert pyramid, jungle temple and swamp hut
//! (`DesertPyramidStructure`, `JungleTempleStructure`, `SwampHutStructure` and their pieces,
//! over `ScatteredFeaturePiece`).
//!
//! Each start is one piece in the start chunk's corner at y 64, facing a random horizontal
//! direction drawn from the start random. The piece settles on the ground the first time it
//! is post-processed: the desert pyramid on the lowest `MOTION_BLOCKING_NO_LEAVES` height
//! under its whole footprint (minus 0..2 blocks), the jungle temple and the swamp hut on the
//! average height of the columns inside the chunk being decorated. Later chunks reuse that
//! height.
//!
//! Some parts read the decorated level's own random (`WorldGenRegion.getRandom()`), shared with
//! the features of the same decoration: the pyramid's cellar entrance and collapsed roof, and
//! the swamp hut's witch and cat spawns (`crate::structure::spawn`), which are stored in the
//! chunk as entity NBT.

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_nbt::Compound;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use crate::feature::level::{FeatureLevel, UPDATE_CLIENTS};
use crate::feature::provider::with_property;
use crate::random::Random;
use crate::structure::bbox::BoundingBox;
use crate::structure::piece::{BlockSelector, PieceExt, make_bounding_box};
use crate::structure::state::rotate_state;
use crate::structure::types::{
    GenerationContext, GenerationStub, HORIZONTAL, PieceGenerator, PiecesBuilder, data_2d,
    random_horizontal,
};
use crate::structure::{
    Piece, PieceHeader, PostProcessContext, Rotation, StructureError, StructureGenerator,
    StructureType,
};

/// The piece id of the desert pyramid (`TeDP`).
pub const DESERT_PYRAMID_PIECE: &str = "minecraft:tedp";
/// The piece id of the jungle temple (`TeJP`).
pub const JUNGLE_TEMPLE_PIECE: &str = "minecraft:tejp";
/// The piece id of the swamp hut (`TeSH`).
pub const SWAMP_HUT_PIECE: &str = "minecraft:tesh";

const DESERT_PYRAMID_LOOT: &str = "minecraft:chests/desert_pyramid";
const DESERT_PYRAMID_ARCHAEOLOGY: &str = "minecraft:archaeology/desert_pyramid";
const JUNGLE_TEMPLE_LOOT: &str = "minecraft:chests/jungle_temple";
const JUNGLE_TEMPLE_DISPENSER_LOOT: &str = "minecraft:chests/jungle_temple_dispenser";

/// The generator of a structure of type `kind` (desert pyramid, jungle temple or swamp hut).
/// These types have no fields beyond the common structure settings.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the family dispatch returns a result for every type"
)]
pub(crate) fn generator(
    kind: StructureType,
    _config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    Ok(match kind {
        StructureType::DesertPyramid | StructureType::JungleTemple | StructureType::SwampHut => {
            Some(Arc::new(ScatteredGenerator { kind }))
        }
        _ => None,
    })
}

// ---------------------------------------------------------------------------------------------
// Generation points shared by the single-piece structures

/// `Structure.onTopOfChunkCenter`: the first occupied `heightmap` height of the base column at
/// the chunk's middle block, if a valid biome could exist in that column.
pub(crate) fn on_top_of_chunk_center<'s>(
    context: &GenerationContext<'_>,
    heightmap: HeightmapKind,
    generator: PieceGenerator<'s>,
) -> Option<GenerationStub<'s>> {
    if !context.could_valid_biome_exist_on_top_of_chunk_center() {
        return None;
    }
    Some(on_top_of_chunk_center_without_biome_check(
        context, heightmap, generator,
    ))
}

/// `Structure.onTopOfChunkCenterWithoutBiomeCheck`.
pub(crate) fn on_top_of_chunk_center_without_biome_check<'s>(
    context: &GenerationContext<'_>,
    heightmap: HeightmapKind,
    generator: PieceGenerator<'s>,
) -> GenerationStub<'s> {
    let x = context.chunk.x * 16 + 8;
    let z = context.chunk.z * 16 + 8;
    let y = context.env.first_occupied_height(x, z, heightmap);
    GenerationStub {
        position: BlockPos::new(x, y, z),
        generator,
    }
}

/// `SinglePieceStructure.findGenerationPoint`: no start when no valid biome can exist above
/// the chunk centre or when the lowest corner of the `width` × `depth` footprint (from the
/// chunk's corner) is below sea level; otherwise on top of the chunk centre.
fn single_piece<'s>(
    context: &GenerationContext<'_>,
    width: i32,
    depth: i32,
    generator: PieceGenerator<'s>,
) -> Option<GenerationStub<'s>> {
    if !context.could_valid_biome_exist_on_top_of_chunk_center() {
        return None;
    }
    let (x, z) = (context.chunk.x * 16, context.chunk.z * 16);
    if context.env.lowest_y(x, z, width, depth) < context.env.heights.sea_level {
        return None;
    }
    Some(on_top_of_chunk_center_without_biome_check(
        context,
        HeightmapKind::WorldSurfaceWg,
        generator,
    ))
}

/// The structure algorithm of the three scattered types.
#[derive(Debug)]
struct ScatteredGenerator {
    kind: StructureType,
}

impl StructureGenerator for ScatteredGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        match self.kind {
            StructureType::DesertPyramid => single_piece(
                context,
                DesertPyramidPiece::WIDTH,
                DesertPyramidPiece::DEPTH,
                Box::new(
                    |builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>| {
                        let (x, z) = (context.chunk.x * 16, context.chunk.z * 16);
                        builder.add(Box::new(DesertPyramidPiece::new(&mut context.random, x, z)));
                    },
                ),
            ),
            StructureType::JungleTemple => single_piece(
                context,
                JungleTemplePiece::WIDTH,
                JungleTemplePiece::DEPTH,
                Box::new(
                    |builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>| {
                        let (x, z) = (context.chunk.x * 16, context.chunk.z * 16);
                        builder.add(Box::new(JungleTemplePiece::new(&mut context.random, x, z)));
                    },
                ),
            ),
            StructureType::SwampHut => on_top_of_chunk_center(
                context,
                HeightmapKind::WorldSurfaceWg,
                Box::new(
                    |builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>| {
                        let (x, z) = (context.chunk.x * 16, context.chunk.z * 16);
                        builder.add(Box::new(SwampHutPiece::new(&mut context.random, x, z)));
                    },
                ),
            ),
            _ => None,
        }
    }

    fn after_place(&self, context: &mut PostProcessContext<'_, '_>, pieces: &mut [Box<dyn Piece>]) {
        if self.kind == StructureType::DesertPyramid {
            desert_pyramid_after_place(context, pieces);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// ScatteredFeaturePiece

/// The fields of `ScatteredFeaturePiece`: the header, the piece's size and the ground height
/// found on the first post-process (`heightPosition`, -1 until then).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScatteredBase {
    /// The common piece fields.
    pub header: PieceHeader,
    /// `width` (local x).
    pub width: i32,
    /// `height`.
    pub height: i32,
    /// `depth` (local z).
    pub depth: i32,
    /// `heightPosition` (`HPos`).
    pub height_position: i32,
}

impl ScatteredBase {
    /// A piece of `kind` at (`west`, 64, `north`), facing a random horizontal direction drawn
    /// from `random`.
    fn new(
        kind: &'static str,
        random: &mut Random,
        west: i32,
        north: i32,
        (width, height, depth): (i32, i32, i32),
    ) -> Self {
        let direction = random_horizontal(random);
        let mut header = PieceHeader::new(
            kind,
            0,
            make_bounding_box(west, 64, north, direction, width, height, depth),
        );
        header.set_orientation(Some(direction));
        Self {
            header,
            width,
            height,
            depth,
            height_position: -1,
        }
    }

    fn save(&self, tag: &mut Compound) {
        tag.insert("Width", self.width);
        tag.insert("Height", self.height);
        tag.insert("Depth", self.depth);
        tag.insert("HPos", self.height_position);
    }

    /// `updateAverageGroundHeight`: the first time, moves the piece onto the average
    /// `MOTION_BLOCKING_NO_LEAVES` height of its columns inside `chunk_box` (plus `offset`);
    /// false when none of its columns is inside.
    fn update_average_ground_height(
        &mut self,
        ground: &FeatureLevel<'_>,
        visible_box: &BoundingBox,
        lift: i32,
    ) -> bool {
        if self.height_position >= 0 {
            return true;
        }
        let footprint = self.header.bbox;
        let Some(mean_height) = average_inside_columns(ground, visible_box, &footprint) else {
            return false;
        };
        self.height_position = mean_height;
        self.header
            .bbox
            .move_by(0, self.height_position - footprint.min_y + lift, 0);
        true
    }

    /// `updateHeightPositionToLowestGroundHeight`: the first time, moves the piece onto the
    /// lowest `MOTION_BLOCKING_NO_LEAVES` height under its whole footprint (plus `offset`),
    /// reading columns outside the chunk too.
    fn update_height_position_to_lowest_ground_height(
        &mut self,
        level: &FeatureLevel<'_>,
        offset: i32,
    ) -> bool {
        if self.height_position >= 0 {
            return true;
        }
        let bbox = self.header.bbox;
        // `getMaxY() + 1`: Plank's `max_y` is already one above the highest block.
        let mut lowest = level.max_y();
        for z in bbox.min_z..=bbox.max_z {
            for x in bbox.min_x..=bbox.max_x {
                lowest = lowest.min(level.height_at(HeightmapKind::MotionBlockingNoLeaves, x, z));
            }
        }
        self.height_position = lowest;
        self.header
            .bbox
            .move_by(0, self.height_position - bbox.min_y + offset, 0);
        true
    }
}

/// The mean `MOTION_BLOCKING_NO_LEAVES` height over the footprint's columns inside
/// `visible_box`, scanned row by row; `None` when no column is inside. The probe height
/// is sixty-four for every column, and the mean truncates.
fn average_inside_columns(
    ground: &FeatureLevel<'_>,
    visible_box: &BoundingBox,
    footprint: &BoundingBox,
) -> Option<i32> {
    let mut height_sum = 0;
    let mut inside_columns = 0;
    for row in footprint.min_z..=footprint.max_z {
        for column_x in footprint.min_x..=footprint.max_x {
            if visible_box.is_inside_xyz(column_x, 64, row) {
                height_sum +=
                    ground.height_at(HeightmapKind::MotionBlockingNoLeaves, column_x, row);
                inside_columns += 1;
            }
        }
    }
    (inside_columns > 0).then(|| height_sum / inside_columns)
}

// ---------------------------------------------------------------------------------------------
// Block states

/// A block's default state with some properties set.
fn state(name: &str, properties: &[(&str, &str)]) -> u16 {
    let mut state = plank_data::blocks::default_state(name).unwrap_or(0);
    for (property, value) in properties {
        state = with_property(state, property, value);
    }
    state
}

/// The states the scattered pieces place, resolved once.
struct Palette {
    air: u16,
    sand: u16,
    sandstone: u16,
    cut_sandstone: u16,
    chiseled_sandstone: u16,
    sandstone_slab: u16,
    /// Sandstone stairs facing north, east, south and west.
    sandstone_stairs: [u16; 4],
    sandstone_stairs_default: u16,
    orange_terracotta: u16,
    blue_terracotta: u16,
    tnt: u16,
    stone_pressure_plate: u16,
    suspicious_sand: u16,
    cobblestone: u16,
    mossy_cobblestone: u16,
    /// Cobblestone stairs facing north, east, south and west.
    cobblestone_stairs: [u16; 4],
    tripwire_hook_attached: [u16; 4],
    tripwire_east_west: u16,
    tripwire_north_south: u16,
    redstone_north_south: u16,
    redstone_north_west: u16,
    redstone_east_west: u16,
    redstone_west_south: u16,
    redstone_north_south_up: u16,
    redstone_all: u16,
    vine_south: u16,
    vine_east: u16,
    chiseled_stone_bricks: u16,
    lever_wall_north: u16,
    sticky_piston_up: u16,
    sticky_piston_west: u16,
    repeater_north: u16,
    spruce_planks: u16,
    oak_log: u16,
    oak_fence: u16,
    potted_red_mushroom: u16,
    crafting_table: u16,
    cauldron: u16,
    /// Spruce stairs facing north, east, south and west.
    spruce_stairs: [u16; 4],
}

/// Index of a horizontal facing in the palette's stair arrays.
const NORTH: usize = 0;
const EAST: usize = 1;
const SOUTH: usize = 2;
const WEST: usize = 3;

fn palette() -> &'static Palette {
    static PALETTE: OnceLock<Palette> = OnceLock::new();
    PALETTE.get_or_init(|| {
        let facings = |name: &str| {
            ["north", "east", "south", "west"].map(|facing| state(name, &[("facing", facing)]))
        };
        let hooks = ["north", "east", "south", "west"].map(|facing| {
            state(
                "minecraft:tripwire_hook",
                &[("facing", facing), ("attached", "true")],
            )
        });
        let wire = |sides: &[(&str, &str)]| state("minecraft:redstone_wire", sides);
        Palette {
            air: state("minecraft:air", &[]),
            sand: state("minecraft:sand", &[]),
            sandstone: state("minecraft:sandstone", &[]),
            cut_sandstone: state("minecraft:cut_sandstone", &[]),
            chiseled_sandstone: state("minecraft:chiseled_sandstone", &[]),
            sandstone_slab: state("minecraft:sandstone_slab", &[]),
            sandstone_stairs: facings("minecraft:sandstone_stairs"),
            sandstone_stairs_default: state("minecraft:sandstone_stairs", &[]),
            orange_terracotta: state("minecraft:orange_terracotta", &[]),
            blue_terracotta: state("minecraft:blue_terracotta", &[]),
            tnt: state("minecraft:tnt", &[]),
            stone_pressure_plate: state("minecraft:stone_pressure_plate", &[]),
            suspicious_sand: state("minecraft:suspicious_sand", &[]),
            cobblestone: state("minecraft:cobblestone", &[]),
            mossy_cobblestone: state("minecraft:mossy_cobblestone", &[]),
            cobblestone_stairs: facings("minecraft:cobblestone_stairs"),
            tripwire_hook_attached: hooks,
            tripwire_east_west: state(
                "minecraft:tripwire",
                &[("east", "true"), ("west", "true"), ("attached", "true")],
            ),
            tripwire_north_south: state(
                "minecraft:tripwire",
                &[("north", "true"), ("south", "true"), ("attached", "true")],
            ),
            redstone_north_south: wire(&[("north", "side"), ("south", "side")]),
            redstone_north_west: wire(&[("north", "side"), ("west", "side")]),
            redstone_east_west: wire(&[("east", "side"), ("west", "side")]),
            redstone_west_south: wire(&[("west", "side"), ("south", "side")]),
            redstone_north_south_up: wire(&[("north", "side"), ("south", "up")]),
            redstone_all: wire(&[
                ("north", "side"),
                ("south", "side"),
                ("east", "side"),
                ("west", "side"),
            ]),
            vine_south: state("minecraft:vine", &[("south", "true")]),
            vine_east: state("minecraft:vine", &[("east", "true")]),
            chiseled_stone_bricks: state("minecraft:chiseled_stone_bricks", &[]),
            lever_wall_north: state("minecraft:lever", &[("facing", "north"), ("face", "wall")]),
            sticky_piston_up: state("minecraft:sticky_piston", &[("facing", "up")]),
            sticky_piston_west: state("minecraft:sticky_piston", &[("facing", "west")]),
            repeater_north: state("minecraft:repeater", &[("facing", "north")]),
            spruce_planks: state("minecraft:spruce_planks", &[]),
            oak_log: state("minecraft:oak_log", &[]),
            oak_fence: state("minecraft:oak_fence", &[]),
            potted_red_mushroom: state("minecraft:potted_red_mushroom", &[]),
            crafting_table: state("minecraft:crafting_table", &[]),
            cauldron: state("minecraft:cauldron", &[]),
            spruce_stairs: facings("minecraft:spruce_stairs"),
        }
    })
}

/// `getStepX()` and `getStepZ()` of a horizontal direction.
const fn step_xz(direction: Direction) -> (i32, i32) {
    match direction {
        Direction::North => (0, -1),
        Direction::South => (0, 1),
        Direction::West => (-1, 0),
        Direction::East => (1, 0),
        _ => (0, 0),
    }
}

// ---------------------------------------------------------------------------------------------
// Desert pyramid

/// `DesertPyramidPiece`: the pyramid, its TNT-trapped treasure room with four chests and the
/// cellar whose sand may turn into suspicious sand (in the structure's `afterPlace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesertPyramidPiece {
    /// The scattered-piece fields.
    pub base: ScatteredBase,
    /// `hasPlacedChest`, indexed by the 2D data value of the chest's direction.
    pub has_placed_chest: [bool; 4],
    /// `potentialSuspiciousSandWorldPositions` (refilled on every post-process; the positions
    /// do not change once the height is fixed).
    pub potential_suspicious_sand: Vec<BlockPos>,
    /// `randomCollapsedRoofPos`.
    pub random_collapsed_roof_pos: BlockPos,
}

impl DesertPyramidPiece {
    /// The footprint along local x.
    pub const WIDTH: i32 = 21;
    /// The footprint along local z.
    pub const DEPTH: i32 = 21;

    /// A pyramid whose north-west corner is at (`west`, 64, `north`), with a random facing.
    pub fn new(random: &mut Random, west: i32, north: i32) -> Self {
        Self {
            base: ScatteredBase::new(
                DESERT_PYRAMID_PIECE,
                random,
                west,
                north,
                (Self::WIDTH, 15, Self::DEPTH),
            ),
            has_placed_chest: [false; 4],
            potential_suspicious_sand: Vec::new(),
            random_collapsed_roof_pos: BlockPos::new(0, 0, 0),
        }
    }

    /// The body of `postProcess` once the height is known; returns the chests placed.
    #[allow(
        clippy::too_many_lines,
        reason = "one block list, as vanilla builds it"
    )]
    fn build(
        &self,
        level: &mut FeatureLevel<'_>,
        cb: &BoundingBox,
        random: &mut Random,
    ) -> [bool; 4] {
        let p = palette();
        let (w, d) = (self.base.width, self.base.depth);
        let filled = |level: &mut FeatureLevel<'_>, a, b, state| {
            self.generate_box(level, cb, a, b, state, state, false);
        };
        let hollow = |level: &mut FeatureLevel<'_>, a, b, edge| {
            self.generate_box(level, cb, a, b, edge, p.air, false);
        };
        let put = |level: &mut FeatureLevel<'_>, state, x, y, z| {
            self.place_block(level, state, x, y, z, cb);
        };
        let [north_stairs, east_stairs, south_stairs, west_stairs] = p.sandstone_stairs;

        filled(level, (0, -4, 0), (w - 1, 0, d - 1), p.sandstone);
        for i in 1..=9 {
            filled(level, (i, i, i), (w - 1 - i, i, d - 1 - i), p.sandstone);
            filled(level, (i + 1, i, i + 1), (w - 2 - i, i, d - 2 - i), p.air);
        }
        for x in 0..w {
            for z in 0..d {
                self.fill_column_down(level, p.sandstone, x, -5, z, cb);
            }
        }

        // The two front towers.
        hollow(level, (0, 0, 0), (4, 9, 4), p.sandstone);
        filled(level, (1, 10, 1), (3, 10, 3), p.sandstone);
        put(level, north_stairs, 2, 10, 0);
        put(level, south_stairs, 2, 10, 4);
        put(level, east_stairs, 0, 10, 2);
        put(level, west_stairs, 4, 10, 2);
        hollow(level, (w - 5, 0, 0), (w - 1, 9, 4), p.sandstone);
        filled(level, (w - 4, 10, 1), (w - 2, 10, 3), p.sandstone);
        put(level, north_stairs, w - 3, 10, 0);
        put(level, south_stairs, w - 3, 10, 4);
        put(level, east_stairs, w - 5, 10, 2);
        put(level, west_stairs, w - 1, 10, 2);

        // The entrance and the corridors to the towers.
        hollow(level, (8, 0, 0), (12, 4, 4), p.sandstone);
        filled(level, (9, 1, 0), (11, 3, 4), p.air);
        for (x, y) in [(9, 1), (9, 2), (9, 3), (10, 3), (11, 3), (11, 2), (11, 1)] {
            put(level, p.cut_sandstone, x, y, 1);
        }
        hollow(level, (4, 1, 1), (8, 3, 3), p.sandstone);
        filled(level, (4, 1, 2), (8, 2, 2), p.air);
        hollow(level, (12, 1, 1), (16, 3, 3), p.sandstone);
        filled(level, (12, 1, 2), (16, 2, 2), p.air);

        // The main hall.
        filled(level, (5, 4, 5), (w - 6, 4, d - 6), p.sandstone);
        filled(level, (9, 4, 9), (11, 4, 11), p.air);
        filled(level, (8, 1, 8), (8, 3, 8), p.cut_sandstone);
        filled(level, (12, 1, 8), (12, 3, 8), p.cut_sandstone);
        filled(level, (8, 1, 12), (8, 3, 12), p.cut_sandstone);
        filled(level, (12, 1, 12), (12, 3, 12), p.cut_sandstone);
        filled(level, (1, 1, 5), (4, 4, 11), p.sandstone);
        filled(level, (w - 5, 1, 5), (w - 2, 4, 11), p.sandstone);
        filled(level, (6, 7, 9), (6, 7, 11), p.sandstone);
        filled(level, (w - 7, 7, 9), (w - 7, 7, 11), p.sandstone);
        filled(level, (5, 5, 9), (5, 7, 11), p.cut_sandstone);
        filled(level, (w - 6, 5, 9), (w - 6, 7, 11), p.cut_sandstone);
        put(level, p.air, 5, 5, 10);
        put(level, p.air, 5, 6, 10);
        put(level, p.air, 6, 6, 10);
        put(level, p.air, w - 6, 5, 10);
        put(level, p.air, w - 6, 6, 10);
        put(level, p.air, w - 7, 6, 10);
        filled(level, (2, 4, 4), (2, 6, 4), p.air);
        filled(level, (w - 3, 4, 4), (w - 3, 6, 4), p.air);
        put(level, north_stairs, 2, 4, 5);
        put(level, north_stairs, 2, 3, 4);
        put(level, north_stairs, w - 3, 4, 5);
        put(level, north_stairs, w - 3, 3, 4);
        filled(level, (1, 1, 3), (2, 2, 3), p.sandstone);
        filled(level, (w - 3, 1, 3), (w - 2, 2, 3), p.sandstone);
        put(level, p.sandstone, 1, 1, 2);
        put(level, p.sandstone, w - 2, 1, 2);
        put(level, p.sandstone_slab, 1, 2, 2);
        put(level, p.sandstone_slab, w - 2, 2, 2);
        put(level, west_stairs, 2, 1, 2);
        put(level, east_stairs, w - 3, 1, 2);
        filled(level, (4, 3, 5), (4, 3, 17), p.sandstone);
        filled(level, (w - 5, 3, 5), (w - 5, 3, 17), p.sandstone);
        filled(level, (3, 1, 5), (4, 2, 16), p.air);
        filled(level, (w - 6, 1, 5), (w - 5, 2, 16), p.air);
        for z in (5..=17).step_by(2) {
            put(level, p.cut_sandstone, 4, 1, z);
            put(level, p.chiseled_sandstone, 4, 2, z);
            put(level, p.cut_sandstone, w - 5, 1, z);
            put(level, p.chiseled_sandstone, w - 5, 2, z);
        }

        // The floor pattern above the treasure room.
        for (x, z) in [
            (10, 7),
            (10, 8),
            (9, 9),
            (11, 9),
            (8, 10),
            (12, 10),
            (7, 10),
            (13, 10),
            (9, 11),
            (11, 11),
            (10, 12),
            (10, 13),
        ] {
            put(level, p.orange_terracotta, x, 0, z);
        }
        put(level, p.blue_terracotta, 10, 0, 10);

        // The tower fronts.
        let orange = p.orange_terracotta;
        let cut = p.cut_sandstone;
        let chiseled = p.chiseled_sandstone;
        let tower_rows = [
            (2, [cut, orange, cut]),
            (3, [cut, orange, cut]),
            (4, [orange, chiseled, orange]),
            (5, [cut, orange, cut]),
            (6, [orange, chiseled, orange]),
            (7, [orange, orange, orange]),
            (8, [cut, cut, cut]),
        ];
        for x in [0, w - 1] {
            for (y, row) in tower_rows {
                for (i, state) in (1..=3).zip(row) {
                    put(level, state, x, y, i);
                }
            }
        }
        for x in [2, w - 3] {
            for (y, row) in tower_rows {
                for (dx, state) in (-1..=1).zip(row) {
                    put(level, state, x + dx, y, 0);
                }
            }
        }

        // The entrance front.
        filled(level, (8, 4, 0), (12, 6, 0), p.cut_sandstone);
        put(level, p.air, 8, 6, 0);
        put(level, p.air, 12, 6, 0);
        put(level, p.orange_terracotta, 9, 5, 0);
        put(level, p.chiseled_sandstone, 10, 5, 0);
        put(level, p.orange_terracotta, 11, 5, 0);

        // The treasure room and its TNT trap.
        filled(level, (8, -14, 8), (12, -11, 12), p.cut_sandstone);
        filled(level, (8, -10, 8), (12, -10, 12), p.chiseled_sandstone);
        filled(level, (8, -9, 8), (12, -9, 12), p.cut_sandstone);
        filled(level, (8, -8, 8), (12, -1, 12), p.sandstone);
        filled(level, (9, -11, 9), (11, -1, 11), p.air);
        put(level, p.stone_pressure_plate, 10, -11, 10);
        self.generate_box(level, cb, (9, -13, 9), (11, -13, 11), p.tnt, p.air, false);
        put(level, p.air, 8, -11, 10);
        put(level, p.air, 8, -10, 10);
        put(level, p.chiseled_sandstone, 7, -10, 10);
        put(level, p.cut_sandstone, 7, -11, 10);
        put(level, p.air, 12, -11, 10);
        put(level, p.air, 12, -10, 10);
        put(level, p.chiseled_sandstone, 13, -10, 10);
        put(level, p.cut_sandstone, 13, -11, 10);
        put(level, p.air, 10, -11, 8);
        put(level, p.air, 10, -10, 8);
        put(level, p.chiseled_sandstone, 10, -10, 7);
        put(level, p.cut_sandstone, 10, -11, 7);
        put(level, p.air, 10, -11, 12);
        put(level, p.air, 10, -10, 12);
        put(level, p.chiseled_sandstone, 10, -10, 13);
        put(level, p.cut_sandstone, 10, -11, 13);

        let mut placed = self.has_placed_chest;
        for direction in HORIZONTAL {
            let index = usize::try_from(data_2d(direction)).unwrap_or(0);
            if !placed[index] {
                let (sx, sz) = step_xz(direction);
                placed[index] = self.create_chest(
                    level,
                    cb,
                    random,
                    10 + sx * 2,
                    -11,
                    10 + sz * 2,
                    DESERT_PYRAMID_LOOT,
                );
            }
        }
        placed
    }

    /// `addCellar`: the stairs and the cellar room. Returns the potential suspicious sand
    /// positions and the collapsed-roof position (world coordinates).
    #[allow(
        clippy::too_many_lines,
        reason = "one block list, as vanilla builds it"
    )]
    fn add_cellar(
        &self,
        level: &mut FeatureLevel<'_>,
        cb: &BoundingBox,
    ) -> (Vec<BlockPos>, BlockPos) {
        let p = palette();
        let (x, y, z) = (16, -4, 13);
        let put = |level: &mut FeatureLevel<'_>, state, x, y, z| {
            self.place_block(level, state, x, y, z, cb);
        };

        // addCellarStairs.
        let stairs = rotate_state(p.sandstone_stairs_default, Rotation::Counterclockwise90);
        put(level, stairs, 13, -1, 17);
        put(level, stairs, 14, -2, 17);
        put(level, stairs, 15, -3, 17);
        let variant = level.region_random().next_boolean();
        for dx in -4..=0 {
            put(level, p.sand, x + dx, y + 4, z + 4);
        }
        put(level, p.sand, x - 2, y + 3, z + 4);
        put(
            level,
            if variant { p.sand } else { p.sandstone },
            x - 1,
            y + 3,
            z + 4,
        );
        put(
            level,
            if variant { p.sandstone } else { p.sand },
            x,
            y + 3,
            z + 4,
        );
        put(level, p.sand, x - 1, y + 2, z + 4);
        put(level, p.sandstone, x, y + 2, z + 4);
        put(level, p.sand, x, y + 1, z + 4);

        // addCellarRoom.
        let cut = p.cut_sandstone;
        let glyphs = p.chiseled_sandstone;
        let ring = |level: &mut FeatureLevel<'_>, ry: i32, state: u16| {
            for (a, b) in [
                ((x - 3, ry, z - 3), (x - 3, ry, z + 2)),
                ((x + 3, ry, z - 3), (x + 3, ry, z + 2)),
                ((x - 3, ry, z - 3), (x + 3, ry, z - 2)),
                ((x - 3, ry, z + 3), (x + 3, ry, z + 3)),
            ] {
                self.generate_box(level, cb, a, b, state, state, true);
            }
        };
        ring(level, y + 1, cut);
        ring(level, y + 2, glyphs);
        ring(level, -1, cut);

        let mut sand = Vec::new();
        let mut place_sand = |sx: i32, sy: i32, sz: i32| {
            sand.push(self.base.header.world_pos(sx, sy, sz));
        };
        for sy in y + 1..=y + 3 {
            for sx in x - 2..=x + 2 {
                for sz in z - 2..=z + 2 {
                    place_sand(sx, sy, sz);
                }
            }
        }

        // placeCollapsedRoof.
        let (x0, y0, z0, x1, z1) = (x - 2, y + 4, z - 2, x + 2, z + 2);
        for rx in x0..=x1 {
            for rz in z0..=z1 {
                let state = if level.region_random().next_float() < 0.33 {
                    p.sandstone
                } else {
                    p.sand
                };
                put(level, state, rx, y0, rz);
            }
        }
        let header = &self.base.header;
        let corner = header.world_pos(x0, y0, z0);
        let mut roof_random = Random::legacy(level.seed())
            .fork_positional()
            .at(corner.x, corner.y, corner.z);
        let roof_x = roof_random.next_int_between_inclusive(x0, x1);
        let roof_z = roof_random.next_int_between_inclusive(z0, z1);
        let roof = BlockPos::new(
            header.world_x(roof_x, roof_z),
            header.world_y(y0),
            header.world_z(roof_x, roof_z),
        );

        let orange = p.orange_terracotta;
        put(level, p.blue_terracotta, x, y, z);
        put(level, orange, x + 1, y, z - 1);
        put(level, orange, x + 1, y, z + 1);
        put(level, orange, x - 1, y, z - 1);
        put(level, orange, x - 1, y, z + 1);
        put(level, orange, x + 2, y, z);
        put(level, orange, x - 2, y, z);
        put(level, orange, x, y, z + 2);
        put(level, orange, x, y, z - 2);
        put(level, orange, x + 3, y, z);
        place_sand(x + 3, y + 1, z);
        place_sand(x + 3, y + 2, z);
        put(level, cut, x + 4, y + 1, z);
        put(level, glyphs, x + 4, y + 2, z);
        put(level, orange, x - 3, y, z);
        place_sand(x - 3, y + 1, z);
        place_sand(x - 3, y + 2, z);
        put(level, cut, x - 4, y + 1, z);
        put(level, glyphs, x - 4, y + 2, z);
        put(level, orange, x, y, z + 3);
        place_sand(x, y + 1, z + 3);
        place_sand(x, y + 2, z + 3);
        put(level, orange, x, y, z - 3);
        place_sand(x, y + 1, z - 3);
        place_sand(x, y + 2, z - 3);
        put(level, cut, x, y + 1, z - 4);
        put(level, glyphs, x, -2, z - 4);
        (sand, roof)
    }
}

impl Piece for DesertPyramidPiece {
    fn header(&self) -> &PieceHeader {
        &self.base.header
    }

    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.base.header
    }

    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        // The offset is drawn on every call, even once the height is fixed.
        let offset = -context.random.next_int_bounded(3);
        if !self
            .base
            .update_height_position_to_lowest_ground_height(context.level, offset)
        {
            return;
        }
        let chunk_box = context.chunk_box;
        self.has_placed_chest = self.build(context.level, &chunk_box, context.random);
        let (sand, roof) = self.add_cellar(context.level, &chunk_box);
        self.potential_suspicious_sand = sand;
        self.random_collapsed_roof_pos = roof;
    }

    fn save(&self, tag: &mut Compound) {
        self.base.save(tag);
        for (index, placed) in self.has_placed_chest.iter().enumerate() {
            tag.insert(format!("hasPlacedChest{index}"), *placed);
        }
    }
}

/// `DesertPyramidStructure.afterPlace`: the collapsed-roof position of each pyramid becomes
/// suspicious sand, then 5 to 7 of the cellar's potential positions (shuffled by a positional
/// random at the centre of the start) become suspicious sand and the rest plain sand.
fn desert_pyramid_after_place(
    post: &mut PostProcessContext<'_, '_>,
    start_pieces: &[Box<dyn Piece>],
) {
    let visible_box = post.chunk_box;
    // Cells are held as (y, z, x) tuples so the set orders them height first, then
    // south, then west. Each pyramid contributes its cellar cells and has its roof
    // cell placed, in piece order.
    let mut collected_cells = BTreeSet::new();
    for pyramid_piece in start_pieces
        .iter()
        .filter_map(|piece| piece.downcast_ref::<DesertPyramidPiece>())
    {
        collected_cells.extend(
            pyramid_piece
                .potential_suspicious_sand
                .iter()
                .map(|cell| (cell.y, cell.z, cell.x)),
        );
        place_suspicious_sand(
            post.level,
            &visible_box,
            pyramid_piece.random_collapsed_roof_pos,
        );
    }
    let mut permuted_cells: Vec<BlockPos> = collected_cells
        .into_iter()
        .map(|(height, south, west)| BlockPos::new(west, height, south))
        .collect();
    let Some(start_box) = crate::structure::types::pieces_bbox(start_pieces) else {
        return;
    };
    let start_centre = start_box.center();
    let mut positional_draws = Random::legacy(post.level.seed()).fork_positional().at(
        start_centre.x,
        start_centre.y,
        start_centre.z,
    );
    crate::structure::shuffle(&mut permuted_cells, &mut positional_draws);
    let candidate_total = i32::try_from(permuted_cells.len()).unwrap_or(i32::MAX);
    let mut suspicious_allowance =
        candidate_total.min(positional_draws.next_int_origin_bound(5, 8));
    let plain_sand = palette().sand;
    for cell in permuted_cells {
        if suspicious_allowance > 0 {
            suspicious_allowance -= 1;
            place_suspicious_sand(post.level, &visible_box, cell);
        } else if visible_box.is_inside(cell) {
            post.level.set_block(cell, plain_sand, UPDATE_CLIENTS);
        }
    }
}

/// `placeSuspiciousSand`: suspicious sand with the pyramid's archaeology loot table, seeded by
/// the packed position.
fn place_suspicious_sand(level: &mut FeatureLevel<'_>, chunk_box: &BoundingBox, pos: BlockPos) {
    if chunk_box.is_inside(pos) {
        level.set_block(pos, palette().suspicious_sand, UPDATE_CLIENTS);
        crate::structure::piece::set_loot_table(level, pos, DESERT_PYRAMID_ARCHAEOLOGY, pos.pack());
    }
}

// ---------------------------------------------------------------------------------------------
// Jungle temple

/// `JungleTemplePiece`: the mossy temple with its tripwire traps (two dispensers), the lever
/// puzzle opening the hidden chest, and the main chest.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the four flags vanilla saves (`placedMainChest`, ...)"
)]
pub struct JungleTemplePiece {
    /// The scattered-piece fields.
    pub base: ScatteredBase,
    /// `placedMainChest`.
    pub placed_main_chest: bool,
    /// `placedHiddenChest`.
    pub placed_hidden_chest: bool,
    /// `placedTrap1`.
    pub placed_trap1: bool,
    /// `placedTrap2`.
    pub placed_trap2: bool,
}

/// `MossStoneSelector`: cobblestone 40% of the time, mossy cobblestone otherwise.
struct MossStoneSelector;

impl BlockSelector for MossStoneSelector {
    fn next(&mut self, random: &mut Random, _x: i32, _y: i32, _z: i32, _edge: bool) -> u16 {
        let p = palette();
        if random.next_float() < 0.4 {
            p.cobblestone
        } else {
            p.mossy_cobblestone
        }
    }
}

impl JungleTemplePiece {
    /// The footprint along local x.
    pub const WIDTH: i32 = 12;
    /// The footprint along local z.
    pub const DEPTH: i32 = 15;

    /// A temple whose north-west corner is at (`west`, 64, `north`), with a random facing.
    pub fn new(random: &mut Random, west: i32, north: i32) -> Self {
        Self {
            base: ScatteredBase::new(
                JUNGLE_TEMPLE_PIECE,
                random,
                west,
                north,
                (Self::WIDTH, 10, Self::DEPTH),
            ),
            placed_main_chest: false,
            placed_hidden_chest: false,
            placed_trap1: false,
            placed_trap2: false,
        }
    }

    /// The body of `postProcess` once the height is known.
    #[allow(
        clippy::too_many_lines,
        reason = "one block list, as vanilla builds it"
    )]
    fn build(&mut self, level: &mut FeatureLevel<'_>, cb: &BoundingBox, random: &mut Random) {
        let p = palette();
        let (w, d) = (self.base.width, self.base.depth);
        let this = &*self;
        let moss = |level: &mut FeatureLevel<'_>, random: &mut Random, a, b| {
            this.generate_box_with(level, cb, a, b, false, random, &mut MossStoneSelector);
        };
        let air = |level: &mut FeatureLevel<'_>, (x0, y0, z0), (x1, y1, z1)| {
            this.generate_air_box(level, cb, x0, y0, z0, x1, y1, z1);
        };
        let put = |level: &mut FeatureLevel<'_>, state, x, y, z| {
            this.place_block(level, state, x, y, z, cb);
        };

        moss(level, random, (0, -4, 0), (w - 1, 0, d - 1));
        moss(level, random, (2, 1, 2), (9, 2, 2));
        moss(level, random, (2, 1, 12), (9, 2, 12));
        moss(level, random, (2, 1, 3), (2, 2, 11));
        moss(level, random, (9, 1, 3), (9, 2, 11));
        moss(level, random, (1, 3, 1), (10, 6, 1));
        moss(level, random, (1, 3, 13), (10, 6, 13));
        moss(level, random, (1, 3, 2), (1, 6, 12));
        moss(level, random, (10, 3, 2), (10, 6, 12));
        moss(level, random, (2, 3, 2), (9, 3, 12));
        moss(level, random, (2, 6, 2), (9, 6, 12));
        moss(level, random, (3, 7, 3), (8, 7, 11));
        moss(level, random, (4, 8, 4), (7, 8, 10));
        air(level, (3, 1, 3), (8, 2, 11));
        air(level, (4, 3, 6), (7, 3, 9));
        air(level, (2, 4, 2), (9, 5, 12));
        air(level, (4, 6, 5), (7, 6, 9));
        air(level, (5, 7, 6), (6, 7, 8));
        air(level, (5, 1, 2), (6, 2, 2));
        air(level, (5, 2, 12), (6, 2, 12));
        air(level, (5, 5, 1), (6, 5, 1));
        air(level, (5, 5, 13), (6, 5, 13));
        put(level, p.air, 1, 5, 5);
        put(level, p.air, 10, 5, 5);
        put(level, p.air, 1, 5, 9);
        put(level, p.air, 10, 5, 9);
        for z in [0, 14] {
            for x in [2, 4, 7, 9] {
                moss(level, random, (x, 4, z), (x, 5, z));
            }
        }
        moss(level, random, (5, 6, 0), (6, 6, 0));
        for x in [0, 11] {
            for z in (2..=12).step_by(2) {
                moss(level, random, (x, 4, z), (x, 5, z));
            }
            moss(level, random, (x, 6, 5), (x, 6, 5));
            moss(level, random, (x, 6, 9), (x, 6, 9));
        }
        moss(level, random, (2, 7, 2), (2, 9, 2));
        moss(level, random, (9, 7, 2), (9, 9, 2));
        moss(level, random, (2, 7, 12), (2, 9, 12));
        moss(level, random, (9, 7, 12), (9, 9, 12));
        moss(level, random, (4, 9, 4), (4, 9, 4));
        moss(level, random, (7, 9, 4), (7, 9, 4));
        moss(level, random, (4, 9, 10), (4, 9, 10));
        moss(level, random, (7, 9, 10), (7, 9, 10));
        moss(level, random, (5, 9, 7), (6, 9, 7));
        let [north_stairs, east_stairs, south_stairs, west_stairs] = p.cobblestone_stairs;
        put(level, north_stairs, 5, 9, 6);
        put(level, north_stairs, 6, 9, 6);
        put(level, south_stairs, 5, 9, 8);
        put(level, south_stairs, 6, 9, 8);
        for x in 4..=7 {
            put(level, north_stairs, x, 0, 0);
        }
        put(level, north_stairs, 4, 1, 8);
        put(level, north_stairs, 4, 2, 9);
        put(level, north_stairs, 4, 3, 10);
        put(level, north_stairs, 7, 1, 8);
        put(level, north_stairs, 7, 2, 9);
        put(level, north_stairs, 7, 3, 10);
        moss(level, random, (4, 1, 9), (4, 1, 9));
        moss(level, random, (7, 1, 9), (7, 1, 9));
        moss(level, random, (4, 1, 10), (7, 2, 10));
        moss(level, random, (5, 4, 5), (6, 4, 5));
        put(level, east_stairs, 4, 4, 5);
        put(level, west_stairs, 7, 4, 5);
        for i in 0..4 {
            put(level, south_stairs, 5, -i, 6 + i);
            put(level, south_stairs, 6, -i, 6 + i);
            air(level, (5, -i, 7 + i), (6, -i, 9 + i));
        }

        // The basement corridors.
        air(level, (1, -3, 12), (10, -1, 13));
        air(level, (1, -3, 1), (3, -1, 13));
        air(level, (1, -3, 1), (9, -1, 5));
        for z in (1..=13).step_by(2) {
            moss(level, random, (1, -3, z), (1, -2, z));
        }
        for z in (2..=12).step_by(2) {
            moss(level, random, (1, -1, z), (3, -1, z));
        }
        moss(level, random, (2, -2, 1), (5, -2, 1));
        moss(level, random, (7, -2, 1), (9, -2, 1));
        moss(level, random, (6, -3, 1), (6, -3, 1));
        moss(level, random, (6, -1, 1), (6, -1, 1));

        // The first tripwire trap.
        let hooks = p.tripwire_hook_attached;
        put(level, hooks[EAST], 1, -3, 8);
        put(level, hooks[WEST], 4, -3, 8);
        put(level, p.tripwire_east_west, 2, -3, 8);
        put(level, p.tripwire_east_west, 3, -3, 8);
        for z in (2..=7).rev() {
            put(level, p.redstone_north_south, 5, -3, z);
        }
        put(level, p.redstone_north_west, 5, -3, 1);
        put(level, p.redstone_east_west, 4, -3, 1);
        put(level, p.mossy_cobblestone, 3, -3, 1);
        let mut placed_trap1 = this.placed_trap1;
        if !placed_trap1 {
            placed_trap1 = this.create_dispenser(
                level,
                cb,
                random,
                (3, -2, 1),
                Direction::North,
                JUNGLE_TEMPLE_DISPENSER_LOOT,
            );
        }
        put(level, p.vine_south, 3, -2, 2);

        // The second tripwire trap.
        put(level, hooks[NORTH], 7, -3, 1);
        put(level, hooks[SOUTH], 7, -3, 5);
        for z in 2..=4 {
            put(level, p.tripwire_north_south, 7, -3, z);
        }
        put(level, p.redstone_east_west, 8, -3, 6);
        put(level, p.redstone_west_south, 9, -3, 6);
        put(level, p.redstone_north_south_up, 9, -3, 5);
        put(level, p.mossy_cobblestone, 9, -3, 4);
        put(level, p.redstone_north_south, 9, -2, 4);
        let mut placed_trap2 = this.placed_trap2;
        if !placed_trap2 {
            placed_trap2 = this.create_dispenser(
                level,
                cb,
                random,
                (9, -2, 3),
                Direction::West,
                JUNGLE_TEMPLE_DISPENSER_LOOT,
            );
        }
        put(level, p.vine_east, 8, -1, 3);
        put(level, p.vine_east, 8, -2, 3);
        let mut placed_main_chest = this.placed_main_chest;
        if !placed_main_chest {
            placed_main_chest = this.create_chest(level, cb, random, 8, -3, 3, JUNGLE_TEMPLE_LOOT);
        }
        for (x, y, z) in [
            (9, -3, 2),
            (8, -3, 1),
            (4, -3, 5),
            (5, -2, 5),
            (5, -1, 5),
            (6, -3, 5),
            (7, -2, 5),
            (7, -1, 5),
            (8, -3, 5),
        ] {
            put(level, p.mossy_cobblestone, x, y, z);
        }
        moss(level, random, (9, -1, 1), (9, -1, 5));

        // The lever puzzle and the hidden chest.
        air(level, (8, -3, 8), (10, -1, 10));
        for x in 8..=10 {
            put(level, p.chiseled_stone_bricks, x, -2, 11);
        }
        for x in 8..=10 {
            put(level, p.lever_wall_north, x, -2, 12);
        }
        moss(level, random, (8, -3, 8), (8, -3, 10));
        moss(level, random, (10, -3, 8), (10, -3, 10));
        put(level, p.mossy_cobblestone, 10, -2, 9);
        put(level, p.redstone_north_south, 8, -2, 9);
        put(level, p.redstone_north_south, 8, -2, 10);
        put(level, p.redstone_all, 10, -1, 9);
        put(level, p.sticky_piston_up, 9, -2, 8);
        put(level, p.sticky_piston_west, 10, -2, 8);
        put(level, p.sticky_piston_west, 10, -1, 8);
        put(level, p.repeater_north, 10, -2, 10);
        let mut placed_hidden_chest = this.placed_hidden_chest;
        if !placed_hidden_chest {
            placed_hidden_chest =
                this.create_chest(level, cb, random, 9, -3, 10, JUNGLE_TEMPLE_LOOT);
        }

        self.placed_trap1 = placed_trap1;
        self.placed_trap2 = placed_trap2;
        self.placed_main_chest = placed_main_chest;
        self.placed_hidden_chest = placed_hidden_chest;
    }
}

impl Piece for JungleTemplePiece {
    fn header(&self) -> &PieceHeader {
        &self.base.header
    }

    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.base.header
    }

    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let chunk_box = context.chunk_box;
        if self
            .base
            .update_average_ground_height(context.level, &chunk_box, 0)
        {
            self.build(context.level, &chunk_box, context.random);
        }
    }

    fn save(&self, tag: &mut Compound) {
        self.base.save(tag);
        tag.insert("placedMainChest", self.placed_main_chest);
        tag.insert("placedHiddenChest", self.placed_hidden_chest);
        tag.insert("placedTrap1", self.placed_trap1);
        tag.insert("placedTrap2", self.placed_trap2);
    }
}

// ---------------------------------------------------------------------------------------------
// Swamp hut

/// `SwampHutPiece`: the hut on stilts, with a witch and a black cat spawned once each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwampHutPiece {
    /// The scattered-piece fields.
    pub base: ScatteredBase,
    /// `spawnedWitch` (`Witch`).
    pub spawned_witch: bool,
    /// `spawnedCat` (`Cat`).
    pub spawned_cat: bool,
}

impl SwampHutPiece {
    /// A hut whose north-west corner is at (`west`, 64, `north`), with a random facing.
    pub fn new(random: &mut Random, west: i32, north: i32) -> Self {
        Self {
            base: ScatteredBase::new(SWAMP_HUT_PIECE, random, west, north, (7, 7, 9)),
            spawned_witch: false,
            spawned_cat: false,
        }
    }

    /// The world position the witch and the cat spawn at.
    pub fn spawn_pos(&self) -> BlockPos {
        self.base.header.world_pos(2, 2, 5)
    }

    fn build(&self, level: &mut FeatureLevel<'_>, cb: &BoundingBox) {
        let p = palette();
        let filled = |level: &mut FeatureLevel<'_>, a, b, state| {
            self.generate_box(level, cb, a, b, state, state, false);
        };
        let put = |level: &mut FeatureLevel<'_>, state, x, y, z| {
            self.place_block(level, state, x, y, z, cb);
        };
        let planks = p.spruce_planks;
        filled(level, (1, 1, 1), (5, 1, 7), planks);
        filled(level, (1, 4, 2), (5, 4, 7), planks);
        filled(level, (2, 1, 0), (4, 1, 0), planks);
        filled(level, (2, 2, 2), (3, 3, 2), planks);
        filled(level, (1, 2, 3), (1, 3, 6), planks);
        filled(level, (5, 2, 3), (5, 3, 6), planks);
        filled(level, (2, 2, 7), (4, 3, 7), planks);
        filled(level, (1, 0, 2), (1, 3, 2), p.oak_log);
        filled(level, (5, 0, 2), (5, 3, 2), p.oak_log);
        filled(level, (1, 0, 7), (1, 3, 7), p.oak_log);
        filled(level, (5, 0, 7), (5, 3, 7), p.oak_log);
        put(level, p.oak_fence, 2, 3, 2);
        put(level, p.oak_fence, 3, 3, 7);
        put(level, p.air, 1, 3, 4);
        put(level, p.air, 5, 3, 4);
        put(level, p.air, 5, 3, 5);
        put(level, p.potted_red_mushroom, 1, 3, 5);
        put(level, p.crafting_table, 3, 2, 6);
        put(level, p.cauldron, 4, 2, 6);
        put(level, p.oak_fence, 1, 2, 1);
        put(level, p.oak_fence, 5, 2, 1);
        let [north_stairs, east_stairs, south_stairs, west_stairs] = p.spruce_stairs;
        filled(level, (0, 4, 1), (6, 4, 1), north_stairs);
        filled(level, (0, 4, 2), (0, 4, 7), east_stairs);
        filled(level, (6, 4, 2), (6, 4, 7), west_stairs);
        filled(level, (0, 4, 8), (6, 4, 8), south_stairs);
        put(
            level,
            with_property(north_stairs, "shape", "outer_right"),
            0,
            4,
            1,
        );
        put(
            level,
            with_property(north_stairs, "shape", "outer_left"),
            6,
            4,
            1,
        );
        put(
            level,
            with_property(south_stairs, "shape", "outer_left"),
            0,
            4,
            8,
        );
        put(
            level,
            with_property(south_stairs, "shape", "outer_right"),
            6,
            4,
            8,
        );
        for z in [2, 7] {
            for x in [1, 5] {
                self.fill_column_down(level, p.oak_log, x, -1, z, cb);
            }
        }
    }
}

impl Piece for SwampHutPiece {
    fn header(&self) -> &PieceHeader {
        &self.base.header
    }

    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.base.header
    }

    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let chunk_box = context.chunk_box;
        if !self
            .base
            .update_average_ground_height(context.level, &chunk_box, 0)
        {
            return;
        }
        self.build(context.level, &chunk_box);
        let pos = self.spawn_pos();
        if !self.spawned_witch && chunk_box.is_inside(pos) {
            self.spawned_witch = true;
            let witch = crate::structure::spawn::witch(context.level, pos);
            context.level.add_entity(witch);
        }
        if !self.spawned_cat && chunk_box.is_inside(pos) {
            self.spawned_cat = true;
            let cat = crate::structure::spawn::swamp_hut_cat(context.level, pos);
            context.level.add_entity(cat);
        }
    }

    fn save(&self, tag: &mut Compound) {
        self.base.save(tag);
        tag.insert("Witch", self.spawned_witch);
        tag.insert("Cat", self.spawned_cat);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use rustc_hash::FxHashMap;
    use std::fmt::Write as _;

    use plank_nbt::Tag;
    use plank_types::ChunkPos;

    use super::*;
    use crate::feature::level::ProtoChunk;
    use crate::pipeline::OverworldGenerator;
    use crate::structure::{StructureEnv, StructureStart};

    /// The oracle's canonical text of a tag (sorted keys).
    pub(crate) fn canon(tag: &Tag, text: &mut String) {
        match tag {
            Tag::Compound(compound) => {
                let mut entries: Vec<(&str, &Tag)> = compound.iter().collect();
                entries.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
                text.push('{');
                for (i, (key, value)) in entries.into_iter().enumerate() {
                    if i > 0 {
                        text.push(',');
                    }
                    text.push_str(key);
                    text.push(':');
                    canon(value, text);
                }
                text.push('}');
            }
            Tag::List(list) => {
                text.push('[');
                for (i, value) in list.iter().enumerate() {
                    if i > 0 {
                        text.push(',');
                    }
                    canon(value, text);
                }
                text.push(']');
            }
            Tag::Byte(value) => {
                let _ = write!(text, "{value}b");
            }
            Tag::Short(value) => {
                let _ = write!(text, "{value}s");
            }
            Tag::Int(value) => {
                let _ = write!(text, "{value}");
            }
            Tag::Long(value) => {
                let _ = write!(text, "{value}L");
            }
            Tag::Float(value) => {
                let _ = write!(text, "{:08x}f", value.to_bits());
            }
            Tag::Double(value) => {
                let _ = write!(text, "{:016x}d", value.to_bits());
            }
            Tag::String(value) => {
                text.push('"');
                for c in value.chars() {
                    if c == '"' || c == '\\' {
                        text.push('\\');
                    }
                    text.push(c);
                }
                text.push('"');
            }
            Tag::ByteArray(values) => array(text, "B", values),
            Tag::IntArray(values) => array(text, "I", values),
            Tag::LongArray(values) => array(text, "L", values),
        }
    }

    fn array<T: std::fmt::Display>(text: &mut String, kind: &str, values: &[T]) {
        let _ = write!(text, "[{kind};");
        for (i, value) in values.iter().enumerate() {
            let _ = write!(text, "{}{value}", if i > 0 { "," } else { "" });
        }
        text.push(']');
    }

    /// FNV-1a over the UTF-8 bytes, as the oracle hashes canonical text.
    pub(crate) fn fnv(text: &str) -> i64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in text.bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        hash.cast_signed()
    }

    /// `StructureStart.createTag` for a valid start (the oracle's `ST` hash input).
    pub(crate) fn start_tag(start: &StructureStart) -> Tag {
        let mut tag = Compound::new();
        let structure = start.structure.as_ref().expect("a valid start");
        tag.insert("id", structure.id.as_str());
        tag.insert("ChunkX", start.chunk.x);
        tag.insert("ChunkZ", start.chunk.z);
        tag.insert("references", start.references);
        let children = start
            .pieces
            .iter()
            .map(|piece| {
                let header = piece.header();
                let mut child = Compound::new();
                child.insert("id", header.kind);
                child.insert("BB", Tag::IntArray(header.bbox.to_array().to_vec()));
                child.insert("O", header.orientation_data());
                child.insert("GD", header.gen_depth);
                piece.save(&mut child);
                Tag::Compound(child)
            })
            .collect();
        tag.insert("Children", Tag::List(children));
        Tag::Compound(tag)
    }

    /// The oracle's `ST` line of a valid start.
    pub(crate) fn start_line(start: &StructureStart) -> String {
        let bbox = start.bbox().expect("a valid start");
        let mut text = String::new();
        canon(&start_tag(start), &mut text);
        format!(
            "ST {} {} {} {} {} {} {} {} {} {} {}",
            start.structure.as_ref().map_or("", |s| s.id.as_str()),
            start.chunk.x,
            start.chunk.z,
            start.pieces.len(),
            bbox.min_x,
            bbox.min_y,
            bbox.min_z,
            bbox.max_x,
            bbox.max_y,
            bbox.max_z,
            fnv(&text)
        )
    }

    /// The start of structure `id` in `chunk` (placement is not checked).
    pub(crate) fn start(env: &StructureEnv<'_>, id: &str, chunk: (i32, i32)) -> StructureStart {
        let structure = env.registry.structure(id).expect("a known structure");
        structure.generate(env, ChunkPos::new(chunk.0, chunk.1), 0)
    }

    /// Terrain chunks (not decorated) around `center`, `radius` chunks out.
    pub(crate) fn terrain(
        generator: &OverworldGenerator,
        center: ChunkPos,
        radius: i32,
    ) -> FxHashMap<ChunkPos, ProtoChunk> {
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let mut chunks = FxHashMap::default();
        for dz in -radius..=radius {
            for dx in -radius..=radius {
                let pos = ChunkPos::new(center.x + dx, center.z + dz);
                chunks.insert(
                    pos,
                    ProtoChunk::new(generator.terrain_chunk(pos, dimension)),
                );
            }
        }
        chunks
    }

    /// Places `start` in `chunk` as the decoration of that chunk would (with the decoration
    /// random of the step), returning the level's region random afterwards.
    pub(crate) fn place(
        generator: &OverworldGenerator,
        chunks: &mut FxHashMap<ChunkPos, ProtoChunk>,
        start: &mut StructureStart,
        chunk: ChunkPos,
    ) -> Random {
        let env = generator.structure_env();
        let fallback = |x: i32, y: i32, z: i32| env.noise_biome(x, y, z);
        let mut level =
            FeatureLevel::new(chunks, chunk, env.seed, env.heights.sea_level, &fallback);
        let mut random = Random::worldgen(0);
        let decoration = random.set_decoration_seed(env.seed, chunk.x * 16, chunk.z * 16);
        random.set_feature_seed(decoration, 0, 4);
        let mut context = PostProcessContext {
            level: &mut level,
            env,
            random: &mut random,
            chunk_box: BoundingBox::writable_area(chunk, env.heights.min_y, env.heights.height),
            chunk,
            reference_pos: BlockPos::new(0, 0, 0),
        };
        start.place_in_chunk(&mut context);
        level.region_random().clone()
    }

    /// Compares the scattered starts with the oracle's `starts` mode: every oracle `ST` line
    /// of these structures (`ORACLE_STARTS`, a `structure-starts-<seed>.txt`) must match
    /// Plank's start in that chunk, and with `ORACLE_PLACEMENT` (a
    /// `structure-placement-<seed>.txt`) Plank's valid starts among the placement candidates
    /// inside the oracle's window are listed when the oracle has no such start.
    #[test]
    #[ignore = "needs oracle files"]
    #[allow(clippy::print_stdout, reason = "a report for oracle sweeps")]
    fn compare_with_oracle_starts() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let seed: i64 = std::env::var("ORACLE_SEED").map_or(0, |s| s.parse().unwrap());
        let ids = [
            "minecraft:desert_pyramid",
            "minecraft:jungle_pyramid",
            "minecraft:swamp_hut",
            "minecraft:buried_treasure",
        ];
        let generator = OverworldGenerator::new(seed).unwrap();
        let env = generator.structure_env();
        let oracle: Vec<String> = std::fs::read_to_string(std::env::var("ORACLE_STARTS").unwrap())
            .unwrap()
            .lines()
            .filter(|line| ids.iter().any(|id| line.starts_with(&format!("ST {id} "))))
            .map(str::to_owned)
            .collect();
        let mut mismatches = 0;
        for line in &oracle {
            let parts: Vec<&str> = line.split_whitespace().collect();
            let chunk = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
            let start = start(&env, parts[1], chunk);
            let ours = if start.is_valid() {
                start_line(&start)
            } else {
                "invalid".to_owned()
            };
            if &ours != line {
                mismatches += 1;
                println!("oracle: {line}");
                println!("plank:  {ours}");
            }
        }
        println!("{} oracle starts, {mismatches} mismatches", oracle.len());
        if let Ok(path) = std::env::var("ORACLE_PLACEMENT") {
            let sets = [
                ("minecraft:desert_pyramids", ids[0]),
                ("minecraft:jungle_temples", ids[1]),
                ("minecraft:swamp_huts", ids[2]),
                ("minecraft:buried_treasures", ids[3]),
            ];
            let radius: i32 = std::env::var("ORACLE_RADIUS").map_or(48, |s| s.parse().unwrap());
            for line in std::fs::read_to_string(path).unwrap().lines() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.first() != Some(&"P") {
                    continue;
                }
                let Some((_, id)) = sets.iter().find(|(set, _)| *set == parts[1]) else {
                    continue;
                };
                let (x, z): (i32, i32) = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
                if x.abs() > radius || z.abs() > radius {
                    continue;
                }
                let start = start(&env, id, (x, z));
                if start.is_valid() && !oracle.contains(&start_line(&start)) {
                    println!("only plank: {}", start_line(&start));
                }
            }
        }
        assert_eq!(mismatches, 0);
    }

    /// Block entities in `chunks` whose `LootTable` is `table`, as (position, seed).
    pub(crate) fn loot_containers(
        chunks: &FxHashMap<ChunkPos, ProtoChunk>,
        table: &str,
    ) -> Vec<(BlockPos, i64)> {
        let int = |tag: Option<&Tag>| match tag {
            Some(Tag::Int(value)) => *value,
            _ => i32::MIN,
        };
        let mut found = Vec::new();
        for proto in chunks.values() {
            for entity in proto.chunk.block_entities().live().values() {
                if !matches!(entity.nbt.get("LootTable"), Some(Tag::String(t)) if t == table) {
                    continue;
                }
                let seed = match entity.nbt.get("LootTableSeed") {
                    Some(&Tag::Long(seed)) => seed,
                    _ => 0,
                };
                let pos = BlockPos::new(
                    int(entity.nbt.get("x")),
                    int(entity.nbt.get("y")),
                    int(entity.nbt.get("z")),
                );
                found.push((pos, seed));
            }
        }
        found.sort_by_key(|(pos, _)| (pos.y, pos.z, pos.x));
        found
    }

    /// The block state at a world position of `chunks`.
    pub(crate) fn block_at(chunks: &FxHashMap<ChunkPos, ProtoChunk>, pos: BlockPos) -> u16 {
        chunks.get(&pos.chunk()).map_or(0, |proto| {
            proto.chunk.block(
                usize::try_from(pos.x & 15).unwrap(),
                pos.y,
                usize::try_from(pos.z & 15).unwrap(),
            )
        })
    }

    fn name(state: u16) -> &'static str {
        plank_data::blocks::block_of_state(state).map_or("?", |block| block.name)
    }

    /// The region random a fresh decoration of `chunk` starts with.
    fn fresh_region_random(
        generator: &OverworldGenerator,
        chunks: &mut FxHashMap<ChunkPos, ProtoChunk>,
        chunk: ChunkPos,
    ) -> Random {
        let env = generator.structure_env();
        let fallback = |x: i32, y: i32, z: i32| env.noise_biome(x, y, z);
        let mut level =
            FeatureLevel::new(chunks, chunk, env.seed, env.heights.sea_level, &fallback);
        level.region_random().clone()
    }

    #[test]
    fn every_scattered_type_has_a_generator() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        for id in [
            "minecraft:desert_pyramid",
            "minecraft:jungle_pyramid",
            "minecraft:swamp_hut",
            "minecraft:buried_treasure",
        ] {
            assert!(
                env.registry.structure(id).unwrap().generator.is_some(),
                "{id}"
            );
        }
    }

    /// Starts pinned from the official jar's `starts` mode (seed 0).
    #[test]
    fn starts_match_the_oracle() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        for expected in [
            "ST minecraft:desert_pyramid 0 -188 1 0 64 -3008 20 78 -2988 -3874581234912635380",
            "ST minecraft:desert_pyramid 77 -213 1 1232 64 -3408 1252 78 -3388 -4848723444096574681",
            "ST minecraft:jungle_pyramid 8 69 1 128 64 1104 139 73 1118 -5440471037201992493",
            "ST minecraft:jungle_pyramid 128 74 1 2048 64 1184 2062 73 1195 3678672553664403534",
            "ST minecraft:swamp_hut -114 19 1 -1824 64 304 -1816 70 310 5175204756777492283",
            "ST minecraft:swamp_hut -105 49 1 -1680 64 784 -1674 70 792 -8990515131281973201",
        ] {
            let parts: Vec<&str> = expected.split_whitespace().collect();
            let chunk = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
            assert_eq!(start_line(&start(&env, parts[1], chunk)), expected);
        }
        // A jungle candidate chunk without a start (outside the biome) stays invalid.
        assert!(!start(&env, "minecraft:desert_pyramid", (8, 69)).is_valid());
    }

    #[test]
    fn desert_pyramid_places_the_trap_the_chests_and_suspicious_sand() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let mut start = start(&env, "minecraft:desert_pyramid", (0, -188));
        let mut chunks = terrain(&generator, ChunkPos::new(0, -187), 2);
        let first = ChunkPos::new(0, -188);
        let mut expected = fresh_region_random(&generator, &mut chunks, first);
        let after = place(&generator, &mut chunks, &mut start, first);
        // The cellar entrance (a boolean) and the 25 collapsed-roof blocks (floats) read the
        // region random on every post-process.
        let _ = expected.next_boolean();
        for _ in 0..25 {
            let _ = expected.next_float();
        }
        assert_eq!(after.clone().next_long(), expected.next_long());
        for chunk in [(1, -188), (0, -187), (1, -187)] {
            place(
                &generator,
                &mut chunks,
                &mut start,
                ChunkPos::new(chunk.0, chunk.1),
            );
        }

        let pyramid = start.pieces[0]
            .downcast_ref::<DesertPyramidPiece>()
            .unwrap();
        assert!(pyramid.base.height_position >= 0);
        assert_eq!(pyramid.has_placed_chest, [true; 4]);
        let header = pyramid.header();
        // The bottom rests on the lowest ground minus 0..2 blocks.
        assert!(header.bbox.min_y <= pyramid.base.height_position);
        assert!(header.bbox.min_y >= pyramid.base.height_position - 2);

        let chests = loot_containers(&chunks, DESERT_PYRAMID_LOOT);
        assert_eq!(chests.len(), 4);
        for (dx, dz) in [(0, -2), (2, 0), (0, 2), (-2, 0)] {
            let pos = header.world_pos(10 + dx, -11, 10 + dz);
            assert!(chests.iter().any(|(chest, _)| *chest == pos), "{pos:?}");
            assert_eq!(name(block_at(&chunks, pos)), "minecraft:chest");
        }
        for x in 9..=11 {
            for z in 9..=11 {
                assert_eq!(
                    name(block_at(&chunks, header.world_pos(x, -13, z))),
                    "minecraft:tnt"
                );
            }
        }
        assert_eq!(
            name(block_at(&chunks, header.world_pos(10, -11, 10))),
            "minecraft:stone_pressure_plate"
        );

        // Suspicious sand: the collapsed-roof block plus 5 to 7 cellar positions, each seeded
        // by its packed position.
        let sand = loot_containers(&chunks, DESERT_PYRAMID_ARCHAEOLOGY);
        assert!((6..=8).contains(&sand.len()), "{}", sand.len());
        assert!(
            sand.iter()
                .any(|(pos, _)| *pos == pyramid.random_collapsed_roof_pos)
        );
        for (pos, seed) in &sand {
            assert_eq!(*seed, pos.pack());
            assert_eq!(name(block_at(&chunks, *pos)), "minecraft:suspicious_sand");
        }
        // The other potential positions are plain sand.
        for pos in &pyramid.potential_suspicious_sand {
            let block = name(block_at(&chunks, *pos));
            assert!(
                block == "minecraft:sand" || block == "minecraft:suspicious_sand",
                "{pos:?} {block}"
            );
        }
        let mut tag = Compound::new();
        pyramid.save(&mut tag);
        assert_eq!(tag.get("hasPlacedChest3"), Some(&Tag::Byte(1)));
        assert_eq!(
            tag.get("HPos"),
            Some(&Tag::Int(pyramid.base.height_position))
        );
    }

    #[test]
    fn jungle_temple_places_traps_levers_and_chests() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let mut start = start(&env, "minecraft:jungle_pyramid", (8, 69));
        let chunk = ChunkPos::new(8, 69);
        let mut chunks = terrain(&generator, chunk, 1);
        let mut expected = fresh_region_random(&generator, &mut chunks, chunk);
        let after = place(&generator, &mut chunks, &mut start, chunk);
        // The temple never reads the region random.
        assert_eq!(after.clone().next_long(), expected.next_long());

        let temple = start.pieces[0].downcast_ref::<JungleTemplePiece>().unwrap();
        assert!(temple.placed_main_chest && temple.placed_hidden_chest);
        assert!(temple.placed_trap1 && temple.placed_trap2);
        let header = temple.header();
        assert_eq!(loot_containers(&chunks, JUNGLE_TEMPLE_LOOT).len(), 2);
        let dispensers = loot_containers(&chunks, JUNGLE_TEMPLE_DISPENSER_LOOT);
        assert_eq!(dispensers.len(), 2);
        let trap1 = header.world_pos(3, -2, 1);
        let state = block_at(&chunks, trap1);
        assert_eq!(name(state), "minecraft:dispenser");
        // Local north, through the piece's mirror and rotation.
        let facing = header.orient_state(with_property(state, "facing", "north"));
        assert_eq!(
            plank_data::blocks::property_of(state, "facing"),
            plank_data::blocks::property_of(facing, "facing")
        );
        for x in 8..=10 {
            assert_eq!(
                name(block_at(&chunks, header.world_pos(x, -2, 12))),
                "minecraft:lever"
            );
        }
        let wire = block_at(&chunks, header.world_pos(2, -3, 8));
        assert_eq!(name(wire), "minecraft:tripwire");
        assert_eq!(
            plank_data::blocks::property_of(wire, "attached"),
            Some("true")
        );
        assert_eq!(
            name(block_at(&chunks, header.world_pos(9, -2, 8))),
            "minecraft:sticky_piston"
        );
        let mut tag = Compound::new();
        temple.save(&mut tag);
        assert_eq!(tag.get("placedTrap2"), Some(&Tag::Byte(1)));
    }

    #[test]
    fn swamp_hut_builds_and_advances_the_region_random_for_its_mobs() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let mut start = start(&env, "minecraft:swamp_hut", (-114, 19));
        let chunk = ChunkPos::new(-114, 19);
        let mut chunks = terrain(&generator, chunk, 1);
        let mut expected = fresh_region_random(&generator, &mut chunks, chunk);
        let after = place(&generator, &mut chunks, &mut start, chunk);
        // Witch: triangle + float. Cat: triangle + float + variant + sound variant.
        for _ in 0..2 {
            let _ = expected.next_double();
            let _ = expected.next_double();
            let _ = expected.next_float();
        }
        let _ = expected.next_int_bounded(1);
        let _ = expected.next_int_bounded(2);
        assert_eq!(after.clone().next_long(), expected.next_long());

        let hut = start.pieces[0].downcast_ref::<SwampHutPiece>().unwrap();
        assert!(hut.spawned_witch && hut.spawned_cat);
        let header = hut.header();
        assert_eq!(
            name(block_at(&chunks, header.world_pos(4, 2, 6))),
            "minecraft:cauldron"
        );
        assert_eq!(
            name(block_at(&chunks, header.world_pos(1, 3, 5))),
            "minecraft:potted_red_mushroom"
        );
        // The corner posts, and below them the stilts down through air and water (on land
        // the ground stops them at once).
        for (x, z) in [(1, 2), (5, 2), (1, 7), (5, 7)] {
            assert_eq!(
                name(block_at(&chunks, header.world_pos(x, 0, z))),
                "minecraft:oak_log"
            );
            let below = name(block_at(&chunks, header.world_pos(x, -1, z)));
            assert!(
                !matches!(below, "minecraft:air" | "minecraft:water"),
                "{below}"
            );
        }

        // A second pass spawns nothing more.
        let mut before = place(&generator, &mut chunks, &mut start, chunk);
        let mut fresh = fresh_region_random(&generator, &mut chunks, chunk);
        assert_eq!(before.next_long(), fresh.next_long());
    }
}
