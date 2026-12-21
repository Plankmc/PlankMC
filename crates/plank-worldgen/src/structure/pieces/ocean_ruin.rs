//! Ocean ruins, warm and cold: single ruins and clusters (`OceanRuinStructure`,
//! `OceanRuinPieces`).
//!
//! The start sits on top of the chunk centre (`OCEAN_FLOOR_WG`). A ruin is large with the
//! structure's `large_probability`; a large ruin is surrounded by a cluster of 4 to 8 small
//! ruins (picked from eight spots around it, skipping those that would overlap it) with the
//! `cluster_probability`. A warm ruin is one sandstone template; a cold ruin stacks three
//! templates of the same number (bricks, cracked and mossy) with decreasing integrity. When
//! post-processed, each ruin moves to the ocean floor at its corner, or to the lowest floor
//! under its footprint when that sits deep below; blocks rot away with the integrity, and up
//! to five sand (warm) or gravel (cold) blocks become suspicious blocks with an archaeology
//! loot table.

use std::sync::{Arc, OnceLock};

use serde_json::Value;

use plank_data::physics::Fluid;
use plank_game::loot::random::RandomSource;
use plank_nbt::Compound;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use crate::feature::blockset::{BlockSet, block_named};
use crate::feature::level::{FeatureLevel, UPDATE_CLIENTS, offset};
use crate::feature::provider::{IntProvider, with_property};
use crate::random::Random;
use crate::structure::bbox::BoundingBox;
use crate::structure::piece::set_loot_table;
use crate::structure::template::piece::TemplatePiece;
use crate::structure::template::processors::{Modifier, ProcessorRule, RuleTest};
use crate::structure::template::{PlaceSettings, Processor};
use crate::structure::types::{
    GenerationContext, GenerationStub, Mirror, PiecesBuilder, Rotation, structure_error,
    transform_pos,
};
use crate::structure::{
    Piece, PieceHeader, PostProcessContext, StructureError, StructureGenerator, StructureType,
};

use super::scattered::on_top_of_chunk_center;

/// The piece id (`ORP`).
pub const OCEAN_RUIN_PIECE: &str = "minecraft:orp";

const WARM_RUINS: [&str; 8] = [
    "minecraft:underwater_ruin/warm_1",
    "minecraft:underwater_ruin/warm_2",
    "minecraft:underwater_ruin/warm_3",
    "minecraft:underwater_ruin/warm_4",
    "minecraft:underwater_ruin/warm_5",
    "minecraft:underwater_ruin/warm_6",
    "minecraft:underwater_ruin/warm_7",
    "minecraft:underwater_ruin/warm_8",
];
const RUINS_BRICK: [&str; 8] = [
    "minecraft:underwater_ruin/brick_1",
    "minecraft:underwater_ruin/brick_2",
    "minecraft:underwater_ruin/brick_3",
    "minecraft:underwater_ruin/brick_4",
    "minecraft:underwater_ruin/brick_5",
    "minecraft:underwater_ruin/brick_6",
    "minecraft:underwater_ruin/brick_7",
    "minecraft:underwater_ruin/brick_8",
];
const RUINS_CRACKED: [&str; 8] = [
    "minecraft:underwater_ruin/cracked_1",
    "minecraft:underwater_ruin/cracked_2",
    "minecraft:underwater_ruin/cracked_3",
    "minecraft:underwater_ruin/cracked_4",
    "minecraft:underwater_ruin/cracked_5",
    "minecraft:underwater_ruin/cracked_6",
    "minecraft:underwater_ruin/cracked_7",
    "minecraft:underwater_ruin/cracked_8",
];
const RUINS_MOSSY: [&str; 8] = [
    "minecraft:underwater_ruin/mossy_1",
    "minecraft:underwater_ruin/mossy_2",
    "minecraft:underwater_ruin/mossy_3",
    "minecraft:underwater_ruin/mossy_4",
    "minecraft:underwater_ruin/mossy_5",
    "minecraft:underwater_ruin/mossy_6",
    "minecraft:underwater_ruin/mossy_7",
    "minecraft:underwater_ruin/mossy_8",
];
const BIG_RUINS_BRICK: [&str; 4] = [
    "minecraft:underwater_ruin/big_brick_1",
    "minecraft:underwater_ruin/big_brick_2",
    "minecraft:underwater_ruin/big_brick_3",
    "minecraft:underwater_ruin/big_brick_8",
];
const BIG_RUINS_MOSSY: [&str; 4] = [
    "minecraft:underwater_ruin/big_mossy_1",
    "minecraft:underwater_ruin/big_mossy_2",
    "minecraft:underwater_ruin/big_mossy_3",
    "minecraft:underwater_ruin/big_mossy_8",
];
const BIG_RUINS_CRACKED: [&str; 4] = [
    "minecraft:underwater_ruin/big_cracked_1",
    "minecraft:underwater_ruin/big_cracked_2",
    "minecraft:underwater_ruin/big_cracked_3",
    "minecraft:underwater_ruin/big_cracked_8",
];
const BIG_WARM_RUINS: [&str; 4] = [
    "minecraft:underwater_ruin/big_warm_4",
    "minecraft:underwater_ruin/big_warm_5",
    "minecraft:underwater_ruin/big_warm_6",
    "minecraft:underwater_ruin/big_warm_7",
];

/// `OceanRuinStructure.Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OceanRuinType {
    /// `warm`: sandstone ruins.
    Warm,
    /// `cold`: stone brick ruins.
    Cold,
}

impl OceanRuinType {
    /// The enum constant name the piece NBT stores (`WARM`, `COLD`).
    pub const fn nbt_name(self) -> &'static str {
        match self {
            Self::Warm => "WARM",
            Self::Cold => "COLD",
        }
    }
}

/// The generator of a structure of type `kind` (ocean ruin), configured by `biome_temp`,
/// `large_probability` and `cluster_probability`.
#[allow(clippy::cast_possible_truncation, reason = "the codec reads floats")]
pub(crate) fn generator(
    kind: StructureType,
    config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    if kind != StructureType::OceanRuin {
        return Ok(None);
    }
    let temperature = match config.get("biome_temp").and_then(Value::as_str) {
        Some("warm") => OceanRuinType::Warm,
        Some("cold") => OceanRuinType::Cold,
        _ => return Err(structure_error("ocean ruin without a valid biome_temp")),
    };
    let probability = |name: &str| {
        config
            .get(name)
            .and_then(Value::as_f64)
            .map(|value| value as f32)
            .ok_or_else(|| structure_error(format!("ocean ruin without {name}")))
    };
    Ok(Some(Arc::new(OceanRuinGenerator {
        temperature,
        large_probability: probability("large_probability")?,
        cluster_probability: probability("cluster_probability")?,
    })))
}

/// `OceanRuinStructure`.
#[derive(Debug)]
struct OceanRuinGenerator {
    temperature: OceanRuinType,
    large_probability: f32,
    cluster_probability: f32,
}

impl StructureGenerator for OceanRuinGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        on_top_of_chunk_center(
            context,
            HeightmapKind::OceanFloorWg,
            Box::new(
                move |builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>| {
                    let position = BlockPos::new(context.chunk.x * 16, 90, context.chunk.z * 16);
                    let rotation = Rotation::random(&mut context.random);
                    self.add_pieces(builder, &mut context.random, position, rotation);
                },
            ),
        )
    }
}

/// `random.nextInt(list.length)` picking one of `names`.
fn pick<'n>(names: &[&'n str], random: &mut Random) -> &'n str {
    let index = random.next_int_bounded(i32::try_from(names.len()).unwrap_or(1));
    names[usize::try_from(index).unwrap_or(0)]
}

/// `StructureTemplate.transform(pos, NONE, rotation, ZERO).offset(origin)`.
const fn rotated_corner(origin: BlockPos, corner: (i32, i32, i32), rotation: Rotation) -> BlockPos {
    let (x, y, z) = transform_pos(corner, Mirror::None, rotation, (0, 0, 0));
    offset(origin, x, y, z)
}

impl OceanRuinGenerator {
    /// `OceanRuinPieces.addPieces`.
    fn add_pieces(
        &self,
        builder: &mut PiecesBuilder,
        random: &mut Random,
        position: BlockPos,
        rotation: Rotation,
    ) {
        let large = random.next_float() <= self.large_probability;
        let integrity = if large { 0.9 } else { 0.8 };
        self.add_piece(builder, random, position, rotation, large, integrity);
        if large && random.next_float() <= self.cluster_probability {
            self.add_cluster(builder, random, rotation, position);
        }
    }

    /// `addClusterRuins`: 4 to 8 small ruins on random spots around the large one.
    fn add_cluster(
        &self,
        builder: &mut PiecesBuilder,
        random: &mut Random,
        rotation: Rotation,
        position: BlockPos,
    ) {
        let anchor = BlockPos::new(position.x, 90, position.z);
        let large_ruin_box = ruin_footprint(anchor, (15, 0, 15), rotation);
        let cluster_origin = BlockPos::new(
            large_ruin_box.min_x,
            large_ruin_box.min_y,
            large_ruin_box.min_z,
        );
        // Draw order matters: the spots around the large ruin come first, then the count.
        let mut candidate_spots = cluster_spots(random, cluster_origin);
        let ruin_count = random.next_int_in_range(4, 8);
        for _ in 0..ruin_count {
            let Some((spot, spot_rotation)) = next_cluster_spot(&mut candidate_spots, random)
            else {
                continue;
            };
            let spot_box = ruin_footprint(spot, (5, 0, 6), spot_rotation);
            if spot_box.intersects(&large_ruin_box) {
                continue;
            }
            self.add_piece(builder, random, spot, spot_rotation, false, 0.8);
        }
    }

    /// `addPiece`: one warm template, or the three stacked cold templates.
    fn add_piece(
        &self,
        builder: &mut PiecesBuilder,
        random: &mut Random,
        position: BlockPos,
        rotation: Rotation,
        large: bool,
        integrity: f32,
    ) {
        match self.temperature {
            OceanRuinType::Warm => {
                // One template, drawn from the size's list.
                let choices: &[&str] = if large { &BIG_WARM_RUINS } else { &WARM_RUINS };
                self.append_piece(
                    builder,
                    pick(choices, random),
                    position,
                    rotation,
                    integrity,
                    large,
                );
            }
            OceanRuinType::Cold => {
                // The same index in all three stacked lists, from a single shared draw.
                let strata: [&[&str]; 3] = if large {
                    [&BIG_RUINS_BRICK, &BIG_RUINS_CRACKED, &BIG_RUINS_MOSSY]
                } else {
                    [&RUINS_BRICK, &RUINS_CRACKED, &RUINS_MOSSY]
                };
                let layer_index = usize::try_from(
                    random.next_int_bounded(i32::try_from(strata[0].len()).unwrap_or(1)),
                )
                .unwrap_or(0);
                let layer_integrities = [integrity, 0.7, 0.5];
                for (layer, layer_integrity) in strata.iter().zip(layer_integrities) {
                    self.append_piece(
                        builder,
                        layer[layer_index],
                        position,
                        rotation,
                        layer_integrity,
                        large,
                    );
                }
            }
        }
    }

    /// Builds one ruin piece and hands it to the start's list.
    fn append_piece(
        &self,
        builder: &mut PiecesBuilder,
        template_name: &str,
        position: BlockPos,
        rotation: Rotation,
        integrity: f32,
        large: bool,
    ) {
        builder.add(Box::new(OceanRuinPiece::new(
            template_name,
            position,
            rotation,
            integrity,
            self.temperature,
            large,
        )));
    }
}

/// The box a ruin at `anchor` with the rotated `far_offset` corner covers.
fn ruin_footprint(
    anchor: BlockPos,
    far_offset: (i32, i32, i32),
    rotation: Rotation,
) -> BoundingBox {
    BoundingBox::from_corners(anchor, rotated_corner(anchor, far_offset, rotation))
}

/// Takes a random remaining cluster spot and rolls its rotation, in that order. `None`
/// (with no draw) once every spot has been taken.
fn next_cluster_spot(
    spots: &mut Vec<BlockPos>,
    random: &mut Random,
) -> Option<(BlockPos, Rotation)> {
    if spots.is_empty() {
        return None;
    }
    let chosen = random.next_int_bounded(i32::try_from(spots.len()).unwrap_or(1));
    let spot = spots.remove(usize::try_from(chosen).unwrap_or(0));
    Some((spot, Rotation::random(random)))
}

/// `allPositions(random, origin)`: the eight cluster spots around the large ruin.
fn cluster_spots(random: &mut Random, origin: BlockPos) -> Vec<BlockPos> {
    let mut spot = |x: (i32, i32, i32), z: (i32, i32, i32)| {
        let dx = x.0 + random.next_int_in_range(x.1, x.2);
        let dz = z.0 + random.next_int_in_range(z.1, z.2);
        offset(origin, dx, 0, dz)
    };
    vec![
        spot((-16, 1, 8), (16, 1, 7)),
        spot((-16, 1, 8), (0, 1, 7)),
        spot((-16, 1, 8), (-16, 4, 8)),
        spot((0, 1, 7), (16, 1, 7)),
        spot((0, 1, 7), (-16, 4, 6)),
        spot((16, 1, 7), (16, 3, 8)),
        spot((16, 1, 7), (0, 1, 7)),
        spot((16, 1, 7), (-16, 4, 8)),
    ]
}

/// The capped rule processor turning up to five `candidate` blocks into `replacement` with the
/// archaeology loot table `table` (`archyRuleProcessor`).
fn archaeology(candidate: &str, replacement: &str, table: &str) -> Processor {
    let output = plank_data::blocks::default_state(replacement).unwrap_or(0);
    let mut rule = ProcessorRule::new(
        RuleTest::Block(block_named(candidate).unwrap_or(u32::MAX)),
        RuleTest::AlwaysTrue,
        output,
    );
    rule.modifier = Modifier::AppendLoot(table.to_owned());
    Processor::Capped {
        delegate: Arc::new(Processor::Rule(Arc::from(vec![rule]))),
        limit: Arc::new(IntProvider::Constant(5)),
    }
}

/// The warm and cold archaeology processors, built once.
fn archaeology_processor(temperature: OceanRuinType) -> Processor {
    static WARM: OnceLock<Processor> = OnceLock::new();
    static COLD: OnceLock<Processor> = OnceLock::new();
    match temperature {
        OceanRuinType::Warm => WARM
            .get_or_init(|| {
                archaeology(
                    "minecraft:sand",
                    "minecraft:suspicious_sand",
                    "minecraft:archaeology/ocean_ruin_warm",
                )
            })
            .clone(),
        OceanRuinType::Cold => COLD
            .get_or_init(|| {
                archaeology(
                    "minecraft:gravel",
                    "minecraft:suspicious_gravel",
                    "minecraft:archaeology/ocean_ruin_cold",
                )
            })
            .clone(),
    }
}

/// `makeSettings(rotation, integrity, type)`: block rot with the integrity, structure blocks
/// and air ignored, then the archaeology processor.
fn settings(rotation: Rotation, integrity: f32, temperature: OceanRuinType) -> PlaceSettings {
    PlaceSettings {
        rotation,
        processors: vec![
            Processor::BlockRot {
                rottable: None,
                integrity,
            },
            Processor::ignore_structure_blocks_and_air(),
            archaeology_processor(temperature),
        ],
        ..PlaceSettings::default()
    }
}

/// `OceanRuinPiece`.
#[derive(Debug, Clone)]
pub struct OceanRuinPiece {
    /// The common piece fields.
    pub header: PieceHeader,
    template: TemplatePiece,
    temperature: OceanRuinType,
    integrity: f32,
    large: bool,
}

impl OceanRuinPiece {
    #[allow(
        clippy::expect_used,
        reason = "the ocean ruin templates are built-in data"
    )]
    fn new(
        name: &str,
        position: BlockPos,
        rotation: Rotation,
        integrity: f32,
        temperature: OceanRuinType,
        large: bool,
    ) -> Self {
        let template =
            TemplatePiece::new(name, settings(rotation, integrity, temperature), position)
                .expect("the ocean ruin templates are built in");
        Self {
            header: template.header(OCEAN_RUIN_PIECE, 0),
            template,
            temperature,
            integrity,
            large,
        }
    }

    /// The template id.
    pub fn template_name(&self) -> &str {
        &self.template.template_name
    }

    /// `getHeight(pos, level, corner)`: the ruin's height, or one above the lowest floor under
    /// its footprint when that floor lies more than two blocks below and enough columns are
    /// deep.
    fn height(level: &FeatureLevel<'_>, origin_pos: BlockPos, opposite_corner: BlockPos) -> i32 {
        let frozen = ice();
        let mut settled_y = origin_pos.y;
        let mut lowest_floor = 512;
        let reference_top = settled_y - 1;
        let mut deep_columns = 0;
        for row in origin_pos.z.min(opposite_corner.z)..=origin_pos.z.max(opposite_corner.z) {
            for column_x in
                origin_pos.x.min(opposite_corner.x)..=origin_pos.x.max(opposite_corner.x)
            {
                let column_floor = floor_below_column(level, column_x, row, origin_pos.y, frozen);
                lowest_floor = lowest_floor.min(column_floor);
                if column_floor < reference_top - 2 {
                    deep_columns += 1;
                }
            }
        }
        let footprint_width = (origin_pos.x - opposite_corner.x).abs();
        if reference_top - lowest_floor > 2 && deep_columns > footprint_width - 2 {
            settled_y = lowest_floor + 1;
        }
        settled_y
    }
}

/// Whether the cell at (`column_x`, `probe_y`, `row`) lets the descent pass: air,
/// water or ice.
fn column_cell_is_open(
    level: &FeatureLevel<'_>,
    column_x: i32,
    probe_y: i32,
    row: i32,
    frozen: &BlockSet,
) -> bool {
    let cell = BlockPos::new(column_x, probe_y, row);
    let cell_state = level.block(cell);
    let in_water = matches!(level.fluid(cell), Fluid::Water | Fluid::FlowingWater);
    plank_data::blocks::is_air(cell_state) || in_water || frozen.contains(cell_state)
}

/// The floor level under one column, descending from just below `start_y` through open
/// cells and stopping above the world's bottom two levels.
fn floor_below_column(
    level: &FeatureLevel<'_>,
    column_x: i32,
    row: i32,
    start_y: i32,
    frozen: &BlockSet,
) -> i32 {
    let mut probe_y = start_y - 1;
    while probe_y > level.min_y() + 1 && column_cell_is_open(level, column_x, probe_y, row, frozen)
    {
        probe_y -= 1;
    }
    probe_y
}

/// `#minecraft:ice`.
fn ice() -> &'static BlockSet {
    static ICE: OnceLock<BlockSet> = OnceLock::new();
    ICE.get_or_init(|| BlockSet::tag("minecraft:ice").unwrap_or_else(|_| BlockSet::of(&[])))
}

impl Piece for OceanRuinPiece {
    fn header(&self) -> &PieceHeader {
        &self.header
    }

    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.header
    }

    fn move_by(&mut self, dx: i32, dy: i32, dz: i32) {
        self.header.bbox.move_by(dx, dy, dz);
        self.template.move_by(dx, dy, dz);
    }

    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let position = self.template.position;
        let floor = context
            .level
            .height_at(HeightmapKind::OceanFloorWg, position.x, position.z);
        let position = BlockPos::new(position.x, floor, position.z);
        let (size_x, _, size_z) = self.template.template.raw_size();
        let corner = rotated_corner(
            position,
            (size_x - 1, 0, size_z - 1),
            self.template.settings.rotation,
        );
        let height = Self::height(context.level, position, corner);
        self.template.position = BlockPos::new(position.x, height, position.z);
        let table = if self.large {
            "minecraft:chests/underwater_ruin_big"
        } else {
            "minecraft:chests/underwater_ruin_small"
        };
        let _entities =
            self.template
                .post_process(
                    &mut self.header,
                    context,
                    |marker, pos, context| match marker {
                        "chest" => {
                            let water = matches!(
                                context.level.fluid(pos),
                                Fluid::Water | Fluid::FlowingWater
                            );
                            let chest =
                                plank_data::blocks::default_state("minecraft:chest").unwrap_or(0);
                            let chest = with_property(
                                chest,
                                "waterlogged",
                                if water { "true" } else { "false" },
                            );
                            let seed = context.random.next_long();
                            context.level.set_block(pos, chest, UPDATE_CLIENTS);
                            set_loot_table(context.level, pos, table, seed);
                        }
                        "drowned" => {
                            // The drowned is spawned (its `finalizeSpawn` draws from the level
                            // random) before the marker's block is replaced.
                            let drowned = crate::structure::spawn::drowned(context.level, pos);
                            context.level.add_entity(drowned);
                            let state = if pos.y > context.level.sea_level() {
                                crate::structure::template::air()
                            } else {
                                plank_data::blocks::default_state("minecraft:water").unwrap_or(0)
                            };
                            context.level.set_block(pos, state, UPDATE_CLIENTS);
                        }
                        _ => {}
                    },
                );
    }

    fn save(&self, tag: &mut Compound) {
        self.template.save(tag);
        tag.insert("Rot", self.template.settings.rotation.nbt_name());
        tag.insert("Integrity", self.integrity);
        tag.insert("BiomeType", self.temperature.nbt_name());
        tag.insert("IsLarge", self.large);
    }
}

#[cfg(test)]
mod tests {
    use plank_types::ChunkPos;

    use super::*;
    use crate::pipeline::OverworldGenerator;
    use crate::structure::pieces::scattered::tests::{
        loot_containers, place, start, start_line, terrain,
    };

    /// Starts pinned from the official jar's `starts` mode (seed 0).
    #[test]
    fn starts_match_the_oracle() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        for expected in [
            "ST minecraft:ocean_ruin_warm 48 -120 5 753 90 -1947 787 105 -1908 -1274895322446381146",
            "ST minecraft:ocean_ruin_warm -36 -119 1 -576 90 -1909 -570 96 -1904 -1435190737092564465",
            "ST minecraft:ocean_ruin_cold -16 -100 3 -262 90 -1600 -256 96 -1595 1664039154968608991",
            "ST minecraft:ocean_ruin_cold 0 -98 3 -6 90 -1568 0 96 -1563 1964994217150162246",
        ] {
            let parts: Vec<&str> = expected.split_whitespace().collect();
            let chunk = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
            assert_eq!(start_line(&start(&env, parts[1], chunk)), expected);
        }
    }

    #[test]
    fn a_warm_cluster_settles_on_the_sea_floor() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let chunk = ChunkPos::new(28, 21);
        let mut start = start(&env, "minecraft:ocean_ruin_warm", (28, 21));
        assert_eq!(start.pieces.len(), 8);
        let mut chunks = terrain(&generator, chunk, 2);
        place(&generator, &mut chunks, &mut start, chunk);
        let large = start.pieces[0].downcast_ref::<OceanRuinPiece>().unwrap();
        assert!(large.template.position.y < 90);
        let _ = loot_containers(&chunks, "minecraft:chests/underwater_ruin_big");
    }

    /// The cluster's pieces in build order: the large ruin first, then the small ruins on
    /// their drawn spots. The spots are drawn before the ruin count, and each ruin removes
    /// its spot, draws its rotation and index in that order — any change moves them.
    #[test]
    fn cluster_pieces_keep_their_spot_order() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let start = start(&env, "minecraft:ocean_ruin_warm", (28, 21));
        let order: Vec<String> = start
            .pieces
            .iter()
            .map(|piece| {
                let ruin = piece.downcast_ref::<OceanRuinPiece>().unwrap();
                let at = ruin.template.position;
                format!("{} {} {} {}", ruin.template_name(), at.x, at.y, at.z)
            })
            .collect();
        assert_eq!(
            order,
            [
                "minecraft:underwater_ruin/big_warm_4 448 90 336",
                "minecraft:underwater_ruin/warm_7 439 90 353",
                "minecraft:underwater_ruin/warm_8 470 90 325",
                "minecraft:underwater_ruin/warm_4 433 90 328",
                "minecraft:underwater_ruin/warm_6 450 90 359",
                "minecraft:underwater_ruin/warm_1 438 90 340",
                "minecraft:underwater_ruin/warm_8 455 90 324",
                "minecraft:underwater_ruin/warm_4 469 90 342",
            ]
        );
    }
}
