//! Nether fossils (`NetherFossilStructure`, `NetherFossilPieces`).
//!
//! The start picks a random column of its chunk and a height from the structure's height
//! provider, then walks down the base noise column until it finds air above soul sand or
//! above a block with a sturdy top face. Starts that reach the sea level find nothing. The one
//! piece is a random fossil template (one of fourteen) with a random rotation, placed without
//! its air and structure blocks.
//!
//! The piece writes its whole box from every chunk it touches (vanilla grows the chunk's box
//! to the fossil's), then half of the fossils get a dried ghast on a random air block of the
//! box's bottom layer, drawn from a positional random keyed by the box's centre.

use std::sync::Arc;

use serde_json::Value;

use plank_data::shapes::Face;
use plank_game::loot::random::RandomSource;
use plank_nbt::Compound;
use plank_types::BlockPos;

use crate::feature::provider::HeightProvider;
use crate::random::Random;
use crate::structure::state::rotate_state;
use crate::structure::template::piece::TemplatePiece;
use crate::structure::template::{PlaceSettings, Processor};
use crate::structure::types::{
    GenerationContext, GenerationStub, PiecesBuilder, Rotation, structure_error,
};
use crate::structure::{
    NoiseColumn, Piece, PieceHeader, PostProcessContext, StructureError, StructureGenerator,
    StructureType,
};

/// The piece id (`NeFos`).
pub const NETHER_FOSSIL_PIECE: &str = "minecraft:nefos";

const FOSSILS: [&str; 14] = [
    "minecraft:nether_fossils/fossil_1",
    "minecraft:nether_fossils/fossil_2",
    "minecraft:nether_fossils/fossil_3",
    "minecraft:nether_fossils/fossil_4",
    "minecraft:nether_fossils/fossil_5",
    "minecraft:nether_fossils/fossil_6",
    "minecraft:nether_fossils/fossil_7",
    "minecraft:nether_fossils/fossil_8",
    "minecraft:nether_fossils/fossil_9",
    "minecraft:nether_fossils/fossil_10",
    "minecraft:nether_fossils/fossil_11",
    "minecraft:nether_fossils/fossil_12",
    "minecraft:nether_fossils/fossil_13",
    "minecraft:nether_fossils/fossil_14",
];

/// The generator of a structure of type `kind` (nether fossil), configured by its `height`.
pub(crate) fn generator(
    kind: StructureType,
    config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    if kind != StructureType::NetherFossil {
        return Ok(None);
    }
    let height = HeightProvider::decode(
        config
            .get("height")
            .ok_or_else(|| structure_error("nether fossil without height"))?,
    )
    .map_err(|error| structure_error(error.to_string()))?;
    Ok(Some(Arc::new(NetherFossilGenerator { height })))
}

/// `NetherFossilStructure`.
#[derive(Debug)]
struct NetherFossilGenerator {
    height: HeightProvider,
}

/// Soul sand, which the height search accepts although its top face is not sturdy.
fn soul_sand() -> u32 {
    static SOUL_SAND: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *SOUL_SAND.get_or_init(|| {
        crate::feature::blockset::block_named("minecraft:soul_sand").unwrap_or(u32::MAX)
    })
}

/// Steps down the column from `start_level`, testing every level on the way, and returns
/// the first level that can carry a fossil: the entry above it is open and the entry at
/// it is solid under the current rule, or soul sand / sturdy-topped under the older one.
/// A start that sinks to sea level without landing finds nothing.
fn descend_to_landing(
    column: &NoiseColumn,
    start_level: i32,
    sea_level: i32,
    current_rule: bool,
) -> Option<i32> {
    let is_landing = |level: i32| {
        if current_rule {
            column.is_solid(level) && column.is_empty(level + 1)
        } else {
            let above = column.block(level + 1);
            let at_level = column.block(level);
            plank_data::blocks::is_air(above)
                && (crate::feature::blockset::block_index(at_level) == soul_sand()
                    || plank_game::blocks::families::state::sturdy(at_level, Face::Up))
        }
    };
    let mut probe = start_level;
    while probe > sea_level {
        probe -= 1;
        if probe > sea_level && is_landing(probe) {
            return Some(probe);
        }
    }
    None
}

impl StructureGenerator for NetherFossilGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        let env = context.env;
        let draws = &mut context.random;
        // Draw order matters: the column within the chunk first, then the height sample.
        let column_x = context.chunk.x * 16 + draws.next_int_bounded(16);
        let column_z = context.chunk.z * 16 + draws.next_int_bounded(16);
        let sampled_level = self.height.sample(draws, env.heights);
        let noise_column = env.base_column(column_x, column_z);
        // The current rule lands on a solid entry under an empty one; the older rule lands
        // on soul sand or a sturdy top face under air. Soul sand never occurs in a base
        // column, whose solid entry is the default block with a sturdy top, so the two
        // land on the same level in noise worlds.
        let current_rule = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
        let landing_level = descend_to_landing(
            &noise_column,
            sampled_level,
            env.heights.sea_level,
            current_rule,
        )?;
        let position = BlockPos::new(column_x, landing_level, column_z);
        Some(GenerationStub {
            position,
            generator: Box::new(
                move |builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>| {
                    let rotation = Rotation::random(&mut context.random);
                    let name =
                        FOSSILS[usize::try_from(context.random.next_int_bounded(14)).unwrap_or(0)];
                    builder.add(Box::new(NetherFossilPiece::new(name, position, rotation)));
                },
            ),
        })
    }
}

/// `makeSettings`: the rotation, no mirror, and no air or structure blocks.
fn settings(rotation: Rotation) -> PlaceSettings {
    PlaceSettings {
        rotation,
        processors: vec![Processor::ignore_structure_blocks_and_air()],
        ..PlaceSettings::default()
    }
}

/// `NetherFossilPiece`.
#[derive(Debug, Clone)]
pub struct NetherFossilPiece {
    /// The common piece fields.
    pub header: PieceHeader,
    template: TemplatePiece,
}

impl NetherFossilPiece {
    #[allow(clippy::expect_used, reason = "the fossil templates are built-in data")]
    fn new(name: &str, position: BlockPos, rotation: Rotation) -> Self {
        let template = TemplatePiece::new(name, settings(rotation), position)
            .expect("the nether fossil templates are built in");
        Self {
            header: template.header(NETHER_FOSSIL_PIECE, 0),
            template,
        }
    }

    /// The template id.
    pub fn template_name(&self) -> &str {
        &self.template.template_name
    }
}

impl Piece for NetherFossilPiece {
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
        let fossil = self.template.bounding_box();
        // Vanilla grows the chunk's box to the fossil's for the rest of this start's
        // placement; the box is fresh for each start.
        let chunk_box = context.chunk_box;
        context.chunk_box.encapsulate(&fossil);
        // Fossil templates hold no entities and no data markers.
        let _entities = self
            .template
            .post_process(&mut self.header, context, |_, _, _| {});
        place_dried_ghast(context, &fossil);
        context.chunk_box = chunk_box;
    }

    fn save(&self, tag: &mut Compound) {
        self.template.save(tag);
        tag.insert("Rot", self.template.settings.rotation.nbt_name());
    }
}

/// `placeDriedGhast`: half of the fossils get a dried ghast, randomly rotated, on an air
/// block of the bottom layer of their box.
fn place_dried_ghast(
    context: &mut PostProcessContext<'_, '_>,
    fossil: &crate::structure::bbox::BoundingBox,
) {
    let center = fossil.center();
    let mut random: Random = Random::legacy(context.level.seed())
        .fork_positional()
        .at(center.x, center.y, center.z);
    if random.next_float() >= 0.5 {
        return;
    }
    let x = fossil.min_x + random.next_int_bounded(fossil.x_span());
    let y = fossil.min_y;
    let z = fossil.min_z + random.next_int_bounded(fossil.z_span());
    let pos = BlockPos::new(x, y, z);
    if plank_data::blocks::is_air(context.level.block(pos)) && context.chunk_box.is_inside(pos) {
        let ghast = plank_data::blocks::default_state("minecraft:dried_ghast").unwrap_or(0);
        let state = rotate_state(ghast, Rotation::random(&mut random));
        context.level.set_block(pos, state, 2);
    }
}
