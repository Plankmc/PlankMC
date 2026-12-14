//! Buried treasure: one chest under the beach (`BuriedTreasureStructure`,
//! `BuriedTreasurePieces`).
//!
//! The start sits on top of the chunk centre (`OCEAN_FLOOR_WG`); its only piece is a one-block
//! box at the chunk's block (9, 90, 9). When post-processed, the piece walks down that column
//! from the `OCEAN_FLOOR_WG` height to the first block standing on sandstone, stone, andesite,
//! granite or diorite, closes the air and liquid around it and places the chest there.

use std::sync::{Arc, OnceLock};

use serde_json::Value;

use plank_game::world::Direction;
use plank_nbt::Compound;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use crate::feature::blockset::{block_index, block_named};
use crate::feature::level::{UPDATE_ALL, offset, step};
use crate::structure::bbox::BoundingBox;
use crate::structure::piece::create_chest_at;
use crate::structure::types::{GenerationContext, GenerationStub, PiecesBuilder};
use crate::structure::{
    Piece, PieceHeader, PostProcessContext, StructureError, StructureGenerator, StructureType,
};

use super::scattered::on_top_of_chunk_center;

/// The piece id (`BTP`).
pub const BURIED_TREASURE_PIECE: &str = "minecraft:btp";

const BURIED_TREASURE_LOOT: &str = "minecraft:chests/buried_treasure";

/// `Direction.values()` order.
const ALL_DIRECTIONS: [Direction; 6] = [
    Direction::Down,
    Direction::Up,
    Direction::North,
    Direction::South,
    Direction::West,
    Direction::East,
];

/// The generator of a structure of type `kind` (buried treasure). The type has no fields
/// beyond the common structure settings.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the family dispatch returns a result for every type"
)]
pub(crate) fn generator(
    kind: StructureType,
    _config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    Ok((kind == StructureType::BuriedTreasure)
        .then(|| Arc::new(BuriedTreasureGenerator) as Arc<dyn StructureGenerator>))
}

/// `BuriedTreasureStructure`.
#[derive(Debug)]
struct BuriedTreasureGenerator;

impl StructureGenerator for BuriedTreasureGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        on_top_of_chunk_center(
            context,
            HeightmapKind::OceanFloorWg,
            Box::new(
                |builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>| {
                    let pos = BlockPos::new(context.chunk.x * 16 + 9, 90, context.chunk.z * 16 + 9);
                    builder.add(Box::new(BuriedTreasurePiece::new(pos)));
                },
            ),
        )
    }
}

/// `BuriedTreasurePiece`: a one-block piece; its box moves to the chest once placed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuriedTreasurePiece {
    /// The common piece fields.
    pub header: PieceHeader,
}

impl BuriedTreasurePiece {
    /// The piece at `pos`.
    pub const fn new(pos: BlockPos) -> Self {
        Self {
            header: PieceHeader::new(BURIED_TREASURE_PIECE, 0, BoundingBox::at(pos)),
        }
    }
}

impl Piece for BuriedTreasurePiece {
    fn header(&self) -> &PieceHeader {
        &self.header
    }

    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.header
    }

    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let level = &mut *context.level;
        let (x, z) = (self.header.bbox.min_x, self.header.bbox.min_z);
        let mut pos = BlockPos::new(x, level.height_at(HeightmapKind::OceanFloorWg, x, z), z);
        let known = known();
        while pos.y > level.min_y() {
            let current = level.block(pos);
            let below = level.block(offset(pos, 0, -1, 0));
            if known.floor.contains(&block_index(below)) {
                let soft = if is_air_or_liquid(current) {
                    known.sand
                } else {
                    current
                };
                for direction in ALL_DIRECTIONS {
                    let relative = step(pos, direction);
                    if !is_air_or_liquid(level.block(relative)) {
                        continue;
                    }
                    let below_relative = level.block(offset(relative, 0, -1, 0));
                    let state = if is_air_or_liquid(below_relative) && direction != Direction::Up {
                        below
                    } else {
                        soft
                    };
                    level.set_block(relative, state, UPDATE_ALL);
                }
                self.header.bbox = BoundingBox::at(pos);
                let chunk_box = context.chunk_box;
                create_chest_at(
                    level,
                    &chunk_box,
                    context.random,
                    pos,
                    BURIED_TREASURE_LOOT,
                    None,
                );
                return;
            }
            pos = offset(pos, 0, -1, 0);
        }
    }

    fn save(&self, _tag: &mut Compound) {}
}

/// `isAir()` or water or lava (any level).
fn is_air_or_liquid(state: u16) -> bool {
    let known = known();
    plank_data::blocks::is_air(state) || {
        let block = block_index(state);
        block == known.water || block == known.lava
    }
}

/// Blocks the piece compares against, resolved once.
struct Known {
    /// Sandstone, stone, andesite, granite and diorite: what the chest may stand on.
    floor: [u32; 5],
    water: u32,
    lava: u32,
    sand: u16,
}

fn known() -> &'static Known {
    static KNOWN: OnceLock<Known> = OnceLock::new();
    KNOWN.get_or_init(|| {
        let block = |name: &str| block_named(name).unwrap_or(u32::MAX);
        Known {
            floor: [
                block("minecraft:sandstone"),
                block("minecraft:stone"),
                block("minecraft:andesite"),
                block("minecraft:granite"),
                block("minecraft:diorite"),
            ],
            water: block("minecraft:water"),
            lava: block("minecraft:lava"),
            sand: plank_data::blocks::default_state("minecraft:sand").unwrap_or(0),
        }
    })
}

#[cfg(test)]
mod tests {
    use plank_types::ChunkPos;

    use super::*;
    use crate::pipeline::OverworldGenerator;
    use crate::structure::pieces::scattered::tests::{
        block_at, loot_containers, place, start, start_line, terrain,
    };

    /// Starts pinned from the official jar's `starts` mode (seed 0).
    #[test]
    fn starts_match_the_oracle() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        for expected in [
            "ST minecraft:buried_treasure 0 -22 1 9 90 -343 9 90 -343 6208055355430534048",
            "ST minecraft:buried_treasure 15 -22 1 249 90 -343 249 90 -343 4111102874506124162",
            "ST minecraft:buried_treasure 48 3 1 777 90 57 777 90 57 -2338118802562587198",
        ] {
            let parts: Vec<&str> = expected.split_whitespace().collect();
            let chunk = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
            assert_eq!(start_line(&start(&env, parts[1], chunk)), expected);
        }
    }

    #[test]
    fn the_chest_lands_on_the_first_stone_below_the_sea_floor() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let mut start = start(&env, "minecraft:buried_treasure", (0, -22));
        let chunk = ChunkPos::new(0, -22);
        let mut chunks = terrain(&generator, chunk, 1);
        place(&generator, &mut chunks, &mut start, chunk);

        let chests = loot_containers(&chunks, BURIED_TREASURE_LOOT);
        assert_eq!(chests.len(), 1);
        let (pos, seed) = chests[0];
        assert_ne!(seed, 0);
        assert_eq!((pos.x, pos.z), (9, -343));
        // The piece's box moved to the chest.
        assert_eq!(start.pieces[0].bbox(), BoundingBox::at(pos));
        let below = block_index(block_at(&chunks, offset(pos, 0, -1, 0)));
        assert!(known().floor.contains(&below));
        // No air or liquid is left next to the chest (except above it, when that is not
        // closed off from the sides).
        for direction in ALL_DIRECTIONS {
            if direction == Direction::Up {
                continue;
            }
            assert!(!is_air_or_liquid(block_at(&chunks, step(pos, direction))));
        }
        let mut tag = plank_nbt::Compound::new();
        start.pieces[0].save(&mut tag);
        assert!(tag.iter().next().is_none());
    }
}
