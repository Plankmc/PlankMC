//! Igloos: the top template and the optional basement (`IglooStructure`, `IglooPieces`).
//!
//! The start sits on top of the chunk centre (`WORLD_SURFACE_WG`). Half of the igloos get a
//! basement: the laboratory 4 to 11 ladder sections down (three blocks each), and one ladder
//! section per level between it and the top. Every piece is built at y 90 plus its offset;
//! when post-processed, each piece is placed relative to the `WORLD_SURFACE_WG` height at the
//! igloo's entrance, so the whole igloo follows the ground while staying aligned.

use std::sync::Arc;

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_nbt::Compound;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use crate::feature::level::{UPDATE_ALL, offset};
use crate::structure::template::piece::TemplatePiece;
use crate::structure::template::{LiquidSettings, PlaceSettings, Processor};
use crate::structure::types::{GenerationContext, GenerationStub, PiecesBuilder, Rotation};
use crate::structure::{
    Piece, PieceHeader, PostProcessContext, StructureError, StructureGenerator, StructureType,
};

use super::scattered::on_top_of_chunk_center;
use super::shipwreck::set_container_loot_table;

/// The piece id (`Iglu`).
pub const IGLOO_PIECE: &str = "minecraft:iglu";

const TOP: &str = "minecraft:igloo/top";
const LADDER: &str = "minecraft:igloo/middle";
const LABORATORY: &str = "minecraft:igloo/bottom";
const IGLOO_LOOT: &str = "minecraft:chests/igloo_chest";

/// The generation height every piece is built at before it follows the ground.
const GENERATION_HEIGHT: i32 = 90;

/// The rotation pivot of each template.
fn pivot(template: &str) -> BlockPos {
    match template {
        LADDER => BlockPos::new(1, 3, 1),
        LABORATORY => BlockPos::new(3, 6, 7),
        _ => BlockPos::new(3, 5, 5),
    }
}

/// The offset of each template from the start position.
fn template_offset(template: &str) -> BlockPos {
    match template {
        LADDER => BlockPos::new(2, -3, 4),
        LABORATORY => BlockPos::new(0, -3, -2),
        _ => BlockPos::new(0, 0, 0),
    }
}

/// The generator of a structure of type `kind` (igloo). The type has no fields beyond the
/// common structure settings.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the family dispatch returns a result for every type"
)]
pub(crate) fn generator(
    kind: StructureType,
    _config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    Ok((kind == StructureType::Igloo)
        .then(|| Arc::new(IglooGenerator) as Arc<dyn StructureGenerator>))
}

/// `IglooStructure`.
#[derive(Debug)]
struct IglooGenerator;

impl StructureGenerator for IglooGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        on_top_of_chunk_center(
            context,
            HeightmapKind::WorldSurfaceWg,
            Box::new(
                |builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>| {
                    let start = BlockPos::new(
                        context.chunk.x * 16,
                        GENERATION_HEIGHT,
                        context.chunk.z * 16,
                    );
                    let rotation = Rotation::random(&mut context.random);
                    add_pieces(builder, &mut context.random, start, rotation);
                },
            ),
        )
    }
}

/// `IglooPieces.addPieces`: the basement (half of the time) and then the top.
fn add_pieces(
    builder: &mut PiecesBuilder,
    draws: &mut crate::random::Random,
    igloo_origin: BlockPos,
    rotation: Rotation,
) {
    // Draw order matters: the basement coin first, and the depth roll only inside it.
    // The laboratory goes in before the ladder sections (rising), the top last.
    if let Some(sections) = basement_sections(draws) {
        append_igloo_piece(builder, LABORATORY, igloo_origin, rotation, sections * 3);
        for section in 0..sections - 1 {
            append_igloo_piece(builder, LADDER, igloo_origin, rotation, section * 3);
        }
    }
    append_igloo_piece(builder, TOP, igloo_origin, rotation, 0);
}

/// How many ladder sections the basement has, when it has one: the coin, then the roll.
fn basement_sections(draws: &mut crate::random::Random) -> Option<i32> {
    (draws.next_double() < 0.5).then(|| draws.next_int_bounded(8) + 4)
}

/// Builds one igloo piece `descent` blocks below the origin and adds it to the start.
fn append_igloo_piece(
    builder: &mut PiecesBuilder,
    template: &str,
    origin: BlockPos,
    rotation: Rotation,
    descent: i32,
) {
    builder.add(Box::new(IglooPiece::new(
        template, origin, rotation, descent,
    )));
}

/// `makeSettings(rotation, template)`: rotated around the template's pivot, structure
/// blocks ignored, waterlogging ignored.
fn settings(rotation: Rotation, template: &str) -> PlaceSettings {
    PlaceSettings {
        rotation,
        pivot: pivot(template),
        processors: vec![Processor::ignore_structure_blocks()],
        liquid: LiquidSettings::IgnoreWaterlogging,
        ..PlaceSettings::default()
    }
}

/// `IglooPiece`: one of the three igloo templates.
#[derive(Debug, Clone)]
pub struct IglooPiece {
    /// The common piece fields.
    pub header: PieceHeader,
    template: TemplatePiece,
}

impl IglooPiece {
    /// The piece of `template` for the start `start`, `depth` blocks down.
    ///
    /// # Panics
    ///
    /// When the built-in igloo templates are missing from the data.
    #[allow(clippy::expect_used, reason = "the igloo templates are built-in data")]
    fn new(template: &str, start: BlockPos, rotation: Rotation, depth: i32) -> Self {
        let shift = template_offset(template);
        let position = offset(start, shift.x, shift.y - depth, shift.z);
        let template = TemplatePiece::new(template, settings(rotation, template), position)
            .expect("the igloo templates are built in");
        Self {
            header: template.header(IGLOO_PIECE, 0),
            template,
        }
    }

    /// The template id.
    pub fn template_name(&self) -> &str {
        &self.template.template_name
    }
}

impl Piece for IglooPiece {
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
        let name = self.template.template_name.clone();
        let settings = settings(self.template.settings.rotation, &name);
        let shift = template_offset(&name);
        let entrance = settings.world_pos(
            self.template.position,
            BlockPos::new(3 - shift.x, 0, -shift.z),
        );
        let height = context
            .level
            .height_at(HeightmapKind::WorldSurfaceWg, entrance.x, entrance.z);
        let old_position = self.template.position;
        self.template.position = offset(old_position, 0, height - GENERATION_HEIGHT - 1, 0);
        // The basement's villager and zombie villager are spawned by the template placement
        // (not finalized).
        let _entities =
            self.template
                .post_process(&mut self.header, context, |marker, pos, context| {
                    if marker == "chest" {
                        context
                            .level
                            .set_block(pos, crate::structure::template::air(), UPDATE_ALL);
                        set_container_loot_table(
                            context.level,
                            context.random,
                            offset(pos, 0, -1, 0),
                            IGLOO_LOOT,
                        );
                    }
                });
        if name == TOP {
            let trapdoor = settings.world_pos(self.template.position, BlockPos::new(3, 0, 5));
            let below = context.level.block(offset(trapdoor, 0, -1, 0));
            if !plank_data::blocks::is_air(below) && !is_ladder(below) {
                let snow = plank_data::blocks::default_state("minecraft:snow_block").unwrap_or(0);
                context.level.set_block(trapdoor, snow, UPDATE_ALL);
            }
        }
        self.template.position = old_position;
    }

    fn save(&self, tag: &mut Compound) {
        self.template.save(tag);
        tag.insert("Rot", self.template.settings.rotation.nbt_name());
    }
}

fn is_ladder(state: u16) -> bool {
    plank_data::blocks::block_of_state(state).is_some_and(|block| block.name == "minecraft:ladder")
}

#[cfg(test)]
mod tests {
    use plank_types::ChunkPos;

    use super::*;
    use crate::feature::blockset::block_index;
    use crate::pipeline::OverworldGenerator;
    use crate::structure::pieces::scattered::tests::{
        block_at, loot_containers, place, start, start_line, terrain,
    };

    /// Starts pinned from the official jar's `starts` mode.
    #[test]
    fn starts_match_the_oracle() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (seed, expected) in [
            (
                0,
                "ST minecraft:igloo 98 192 6 1568 72 3070 1574 94 3079 8486544933532468929",
            ),
            (
                0,
                "ST minecraft:igloo -213 196 1 -3407 90 3138 -3400 94 3144 -1170794288375714537",
            ),
        ] {
            let generator = OverworldGenerator::new(seed).unwrap();
            let env = generator.structure_env();
            let parts: Vec<&str> = expected.split_whitespace().collect();
            let chunk = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
            assert_eq!(start_line(&start(&env, parts[1], chunk)), expected);
        }
    }

    #[test]
    fn the_basement_hangs_below_the_top_and_gets_its_chest() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let chunk = ChunkPos::new(98, 192);
        let mut start = start(&env, "minecraft:igloo", (98, 192));
        assert_eq!(start.pieces.len(), 6);
        let mut chunks = terrain(&generator, chunk, 1);
        for z in -1..=1 {
            for x in -1..=1 {
                place(
                    &generator,
                    &mut chunks,
                    &mut start,
                    ChunkPos::new(chunk.x + x, chunk.z + z),
                );
            }
        }
        let chests = loot_containers(&chunks, IGLOO_LOOT);
        assert_eq!(chests.len(), 1);
        assert_ne!(chests[0].1, 0);
        // Every ladder section holds ladders down to the laboratory.
        let top = start.pieces[5].bbox();
        let laboratory = start.pieces[0].bbox();
        assert!(laboratory.max_y < top.min_y);
        let ladder = plank_data::blocks::default_state("minecraft:ladder").unwrap();
        let ladders = (laboratory.min_y..top.max_y)
            .filter(|&y| {
                (top.min_x..=top.max_x).any(|x| {
                    (top.min_z..=top.max_z).any(|z| {
                        block_index(block_at(&chunks, BlockPos::new(x, y, z)))
                            == block_index(ladder)
                    })
                })
            })
            .count();
        assert!(ladders > 10, "{ladders} ladder levels");
    }
}
