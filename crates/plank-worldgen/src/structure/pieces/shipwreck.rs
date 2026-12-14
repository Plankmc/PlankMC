//! Shipwrecks, normal and beached (`ShipwreckStructure`, `ShipwreckPieces`).
//!
//! The start sits on top of the chunk centre (`OCEAN_FLOOR_WG`, or `WORLD_SURFACE_WG` when
//! beached). One random ship template is built at the chunk's corner at y 90, rotated
//! around (4, 0, 15). A ship small enough for the decoration region gets its height when it
//! is first post-processed: the mean of the heightmap over its footprint, or (beached) the
//! lowest footprint height minus half the ship's height and up to two more blocks. Larger
//! ships get their height from the base noise when the start is built. Data markers above
//! the chests name their loot tables; some templates hold several palettes, drawn from the
//! template position.

use std::sync::Arc;

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_nbt::Compound;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use crate::feature::level::{FeatureLevel, offset};
use crate::random::Random;
use crate::structure::piece::set_loot_table;
use crate::structure::template::piece::TemplatePiece;
use crate::structure::template::{PlaceSettings, Processor};
use crate::structure::types::structure_error;
use crate::structure::types::{GenerationContext, GenerationStub, PiecesBuilder, Rotation};
use crate::structure::{
    Piece, PieceHeader, PostProcessContext, StructureError, StructureGenerator, StructureType,
};

use super::scattered::on_top_of_chunk_center;

/// The piece id (`Shipwreck`).
pub const SHIPWRECK_PIECE: &str = "minecraft:shipwreck";

/// The rotation pivot of every ship.
const PIVOT: BlockPos = BlockPos::new(4, 0, 15);

/// Ships larger than this (in x or y) get their height when the start is built.
const MAX_REGION_SIZE: i32 = 32;

const BEACHED: [&str; 11] = [
    "minecraft:shipwreck/with_mast",
    "minecraft:shipwreck/sideways_full",
    "minecraft:shipwreck/sideways_fronthalf",
    "minecraft:shipwreck/sideways_backhalf",
    "minecraft:shipwreck/rightsideup_full",
    "minecraft:shipwreck/rightsideup_fronthalf",
    "minecraft:shipwreck/rightsideup_backhalf",
    "minecraft:shipwreck/with_mast_degraded",
    "minecraft:shipwreck/rightsideup_full_degraded",
    "minecraft:shipwreck/rightsideup_fronthalf_degraded",
    "minecraft:shipwreck/rightsideup_backhalf_degraded",
];

const OCEAN: [&str; 20] = [
    "minecraft:shipwreck/with_mast",
    "minecraft:shipwreck/upsidedown_full",
    "minecraft:shipwreck/upsidedown_fronthalf",
    "minecraft:shipwreck/upsidedown_backhalf",
    "minecraft:shipwreck/sideways_full",
    "minecraft:shipwreck/sideways_fronthalf",
    "minecraft:shipwreck/sideways_backhalf",
    "minecraft:shipwreck/rightsideup_full",
    "minecraft:shipwreck/rightsideup_fronthalf",
    "minecraft:shipwreck/rightsideup_backhalf",
    "minecraft:shipwreck/with_mast_degraded",
    "minecraft:shipwreck/upsidedown_full_degraded",
    "minecraft:shipwreck/upsidedown_fronthalf_degraded",
    "minecraft:shipwreck/upsidedown_backhalf_degraded",
    "minecraft:shipwreck/sideways_full_degraded",
    "minecraft:shipwreck/sideways_fronthalf_degraded",
    "minecraft:shipwreck/sideways_backhalf_degraded",
    "minecraft:shipwreck/rightsideup_full_degraded",
    "minecraft:shipwreck/rightsideup_fronthalf_degraded",
    "minecraft:shipwreck/rightsideup_backhalf_degraded",
];

/// The loot table each data marker names.
fn marker_loot(marker: &str) -> Option<&'static str> {
    match marker {
        "map_chest" => Some("minecraft:chests/shipwreck_map"),
        "treasure_chest" => Some("minecraft:chests/shipwreck_treasure"),
        "supply_chest" => Some("minecraft:chests/shipwreck_supply"),
        _ => None,
    }
}

/// The generator of a structure of type `kind` (shipwreck), configured by `is_beached`.
pub(crate) fn generator(
    kind: StructureType,
    config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    if kind != StructureType::Shipwreck {
        return Ok(None);
    }
    let beached = config
        .get("is_beached")
        .and_then(Value::as_bool)
        .ok_or_else(|| structure_error("shipwreck without is_beached"))?;
    Ok(Some(Arc::new(ShipwreckGenerator { beached })))
}

/// `ShipwreckStructure`.
#[derive(Debug)]
struct ShipwreckGenerator {
    beached: bool,
}

const fn heightmap(beached: bool) -> HeightmapKind {
    if beached {
        HeightmapKind::WorldSurfaceWg
    } else {
        HeightmapKind::OceanFloorWg
    }
}

impl StructureGenerator for ShipwreckGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        on_top_of_chunk_center(
            context,
            heightmap(self.beached),
            Box::new(
                move |builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>| {
                    self.generate_pieces(builder, context);
                },
            ),
        )
    }
}

impl ShipwreckGenerator {
    /// `generatePieces`: one random ship; a large ship takes its height from the base noise.
    #[allow(
        clippy::expect_used,
        reason = "the shipwreck templates are built-in data"
    )]
    fn generate_pieces(&self, builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>) {
        let rotation = Rotation::random(&mut context.random);
        let position = BlockPos::new(context.chunk.x * 16, 90, context.chunk.z * 16);
        let names: &[&str] = if self.beached { &BEACHED } else { &OCEAN };
        let index = context
            .random
            .next_int_bounded(i32::try_from(names.len()).unwrap_or(1));
        let name = names[usize::try_from(index).unwrap_or(0)];
        let mut piece = ShipwreckPiece::new(name, position, rotation, self.beached)
            .expect("the shipwreck templates are built in");
        if piece.is_too_big_for_the_region() {
            let bbox = piece.header.bbox;
            let env = context.env;
            let height = if self.beached {
                // Vanilla passes the box's x span as the minimum z and its minimum z as the x
                // size here; kept for parity.
                let min_y = env.lowest_y(bbox.min_x, bbox.x_span(), bbox.min_z, bbox.z_span());
                piece.beached_height(min_y, &mut context.random)
            } else {
                env.mean_first_occupied_height(bbox.min_x, bbox.x_span(), bbox.min_z, bbox.z_span())
            };
            piece.adjust_height(height);
        }
        builder.add(Box::new(piece));
    }
}

/// `makeSettings(rotation)`: rotated around [`PIVOT`], structure blocks and air ignored.
fn settings(rotation: Rotation) -> PlaceSettings {
    PlaceSettings {
        rotation,
        pivot: PIVOT,
        processors: vec![Processor::ignore_structure_blocks_and_air()],
        ..PlaceSettings::default()
    }
}

/// `ShipwreckPiece`.
#[derive(Debug, Clone)]
pub struct ShipwreckPiece {
    /// The common piece fields.
    pub header: PieceHeader,
    template: TemplatePiece,
    beached: bool,
    height_adjusted: bool,
}

impl ShipwreckPiece {
    fn new(
        name: &str,
        position: BlockPos,
        rotation: Rotation,
        beached: bool,
    ) -> Result<Self, crate::feature::FeatureError> {
        let template = TemplatePiece::new(name, settings(rotation), position)?;
        Ok(Self {
            header: template.header(SHIPWRECK_PIECE, 0),
            template,
            beached,
            height_adjusted: false,
        })
    }

    /// The template id.
    pub fn template_name(&self) -> &str {
        &self.template.template_name
    }

    /// `isTooBigToFitInWorldGenRegion`.
    fn is_too_big_for_the_region(&self) -> bool {
        let (x, y, _) = self.template.template.raw_size();
        x > MAX_REGION_SIZE || y > MAX_REGION_SIZE
    }

    /// `calculateBeachedPosition(minY, random)`.
    fn beached_height(&self, min_y: i32, random: &mut Random) -> i32 {
        min_y - self.template.template.raw_size().1 / 2 - random.next_int_bounded(3)
    }

    /// `adjustPositionHeight(height)`: moves the template (not the box) to `height`.
    const fn adjust_height(&mut self, height: i32) {
        self.height_adjusted = true;
        let position = self.template.position;
        self.template.position = BlockPos::new(position.x, height, position.z);
    }
}

impl Piece for ShipwreckPiece {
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
        if !self.height_adjusted && !self.is_too_big_for_the_region() {
            let level = &*context.level;
            let kind = heightmap(self.beached);
            let (size_x, _, size_z) = self.template.template.raw_size();
            let position = self.template.position;
            let mut min_y = level.max_y();
            let mut mean = 0;
            let base = size_x * size_z;
            if base == 0 {
                mean = level.height_at(kind, position.x, position.z);
            } else {
                for z in position.z..position.z + size_z {
                    for x in position.x..position.x + size_x {
                        let height = level.height_at(kind, x, z);
                        mean += height;
                        min_y = min_y.min(height);
                    }
                }
                mean /= base;
            }
            let height = if self.beached {
                self.beached_height(min_y, context.random)
            } else {
                mean
            };
            self.adjust_height(height);
        }
        // Shipwrecks hold no entities.
        let _entities =
            self.template
                .post_process(&mut self.header, context, |marker, pos, context| {
                    if let Some(table) = marker_loot(marker) {
                        set_container_loot_table(
                            context.level,
                            context.random,
                            offset(pos, 0, -1, 0),
                            table,
                        );
                    }
                });
    }

    fn save(&self, tag: &mut Compound) {
        self.template.save(tag);
        tag.insert("isBeached", self.beached);
        tag.insert("Rot", self.template.settings.rotation.nbt_name());
        tag.insert("height_adjusted", self.height_adjusted);
    }
}

/// The block entity types of `RandomizableContainerBlockEntity` (Paper's data marker loot
/// tables only go to these).
const RANDOMIZABLE_CONTAINERS: [&str; 8] = [
    "minecraft:chest",
    "minecraft:trapped_chest",
    "minecraft:barrel",
    "minecraft:dispenser",
    "minecraft:dropper",
    "minecraft:hopper",
    "minecraft:shulker_box",
    "minecraft:crafter",
];

/// `setCraftLootTable(level, pos, random, table)`: when the block entity at `pos` is a
/// randomizable container, gives it `table` with a seed drawn from `random`; otherwise draws
/// nothing.
pub(super) fn set_container_loot_table(
    level: &mut FeatureLevel<'_>,
    random: &mut Random,
    pos: BlockPos,
    table: &str,
) {
    let container = level.block_entity_mut(pos).is_some_and(|entity| {
        RANDOMIZABLE_CONTAINERS.contains(&plank_game::blocks::families::block_entity::kind_name(
            entity.kind,
        ))
    });
    if container {
        let seed = random.next_long();
        set_loot_table(level, pos, table, seed);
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
            "ST minecraft:shipwreck 60 -127 1 958 90 -2021 979 98 -2013 3019947380592479414",
            "ST minecraft:shipwreck 101 -117 1 1605 90 -1861 1628 98 -1853 -7190079378133855518",
            "ST minecraft:shipwreck_beached 14 8 1 216 90 139 243 98 147 287148349925038567",
            "ST minecraft:shipwreck_beached -36 25 1 -584 90 411 -557 110 419 -2195159113579031063",
        ] {
            let parts: Vec<&str> = expected.split_whitespace().collect();
            let chunk = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
            assert_eq!(start_line(&start(&env, parts[1], chunk)), expected);
        }
    }

    #[test]
    fn the_ship_settles_once_and_fills_its_chests() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let chunk = ChunkPos::new(-21, -33);
        let mut start = start(&env, "minecraft:shipwreck", (-21, -33));
        let mut chunks = terrain(&generator, chunk, 2);
        place(&generator, &mut chunks, &mut start, chunk);
        let piece = start.pieces[0].downcast_ref::<ShipwreckPiece>().unwrap();
        assert!(piece.height_adjusted);
        let settled = piece.template.position;
        assert_ne!(settled.y, 90);
        place(&generator, &mut chunks, &mut start, ChunkPos::new(-21, -32));
        let piece = start.pieces[0].downcast_ref::<ShipwreckPiece>().unwrap();
        assert_eq!(piece.template.position, settled);
        let chests: usize = ["map", "treasure", "supply"]
            .iter()
            .map(|kind| {
                loot_containers(&chunks, &format!("minecraft:chests/shipwreck_{kind}")).len()
            })
            .sum();
        assert!(chests > 0);
    }
}
