//! Jigsaw structures (`JigsawStructure`, `JigsawPlacement`): template pools, pool elements and
//! aliases, the placer and `PoolElementStructurePiece`. Villages, pillager outposts, abandoned
//! camps, ancient cities, trail ruins and trial chambers (bastions are deferred).
//!
//! * `pool`: template pools, decoded once per id.
//! * `element`: pool elements (single, legacy, list, feature, empty) and their placement.
//! * `alias`: pool alias bindings, resolved per start.
//! * `shape`: the free space the placer fills, as exact integer box logic.
//! * `placer`: `JigsawPlacement.Placer`.
//! * `piece`: `PoolElementStructurePiece`.
//!
//! The start (`JigsawPlacement.addPieces`): the start height is sampled at the chunk's
//! corner, aliases are resolved for that position, then a rotation and a start element are
//! drawn. With `start_jigsaw_name`, the start is anchored on a randomly drawn jigsaw of that
//! name. With `project_start_to_heightmap`, the centre piece is lifted to the surface (the
//! start height then acts as an offset). The free space is the box within
//! `max_distance_from_center` of the centre (clamped by the dimension padding) minus the
//! centre piece.

mod alias;
mod element;
mod piece;
mod placer;
mod pool;
mod shape;

use std::sync::Arc;

use serde_json::Value;

use plank_types::BlockPos;
use plank_world::HeightmapKind;

use crate::feature::provider::HeightProvider;
use crate::structure::template::LiquidSettings;
use crate::structure::types::{
    GenerationContext, GenerationStub, Piece, PiecesBuilder, Rotation, StructureError,
    StructureGenerator, StructureType, structure_error,
};

use alias::{AliasBinding, AliasLookup, normalize};
use piece::JigsawPiece;
use placer::Placer;
use shape::FreeSpace;

/// `DimensionType.Y_SIZE`, the default vertical `max_distance_from_center`.
const Y_SIZE: i32 = 4064;

/// A `minecraft:jigsaw` structure's configuration.
#[derive(Debug)]
struct JigsawGenerator {
    /// `start_pool`.
    start_pool: String,
    /// `start_jigsaw_name`.
    start_jigsaw_name: Option<String>,
    /// `size`.
    max_depth: i32,
    /// `start_height`.
    start_height: HeightProvider,
    /// `use_expansion_hack`.
    expansion_hack: bool,
    /// `project_start_to_heightmap`.
    project_to: Option<HeightmapKind>,
    /// `max_distance_from_center` (horizontal, vertical).
    max_distance: (i32, i32),
    /// `pool_aliases`.
    aliases: Vec<AliasBinding>,
    /// `dimension_padding` (bottom, top); `None` when absent (vanilla's `ZERO` instance,
    /// which skips the height check).
    padding: Option<(i32, i32)>,
    /// `liquid_settings`.
    liquid: LiquidSettings,
}

/// The generator of a `minecraft:jigsaw` structure configured by `config`; `None` for other
/// types and for bastions (deferred).
pub(crate) fn generator(
    kind: StructureType,
    config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    if kind != StructureType::Jigsaw {
        return Ok(None);
    }
    let generator = JigsawGenerator::decode(config)?;
    if generator.start_pool.starts_with("minecraft:bastion/") {
        return Ok(None);
    }
    Ok(Some(Arc::new(generator)))
}

impl JigsawGenerator {
    fn decode(config: &Value) -> Result<Self, StructureError> {
        let string = |name: &str| config.get(name).and_then(Value::as_str);
        let int = |value: Option<&Value>| {
            value
                .and_then(Value::as_i64)
                .and_then(|n| i32::try_from(n).ok())
        };
        let start_pool = string("start_pool")
            .map(normalize)
            .ok_or_else(|| structure_error("jigsaw structure without start_pool"))?;
        let max_depth = int(config.get("size"))
            .ok_or_else(|| structure_error("jigsaw structure without size"))?;
        let start_height = HeightProvider::decode(
            config
                .get("start_height")
                .ok_or_else(|| structure_error("jigsaw structure without start_height"))?,
        )
        .map_err(|error| structure_error(error.to_string()))?;
        let project_to = match string("project_start_to_heightmap") {
            None => None,
            Some(name) => Some(
                HeightmapKind::from_nbt_name(name)
                    .ok_or_else(|| structure_error(format!("unknown heightmap '{name}'")))?,
            ),
        };
        let max_distance = match config.get("max_distance_from_center") {
            Some(Value::Object(map)) => {
                let horizontal = int(map.get("horizontal")).ok_or_else(|| {
                    structure_error("max_distance_from_center without horizontal")
                })?;
                (horizontal, int(map.get("vertical")).unwrap_or(Y_SIZE))
            }
            value => {
                let value = int(value)
                    .ok_or_else(|| structure_error("jigsaw structure without max_distance"))?;
                (value, value)
            }
        };
        let aliases = config
            .get("pool_aliases")
            .and_then(Value::as_array)
            .map(|list| list.iter().map(AliasBinding::decode).collect())
            .transpose()?
            .unwrap_or_default();
        let padding = match config.get("dimension_padding") {
            None => None,
            Some(Value::Object(map)) => Some((
                int(map.get("bottom")).unwrap_or(0),
                int(map.get("top")).unwrap_or(0),
            )),
            Some(value) => {
                let value =
                    int(Some(value)).ok_or_else(|| structure_error("bad dimension_padding"))?;
                Some((value, value))
            }
        };
        let liquid = match string("liquid_settings") {
            None => LiquidSettings::ApplyWaterlogging,
            Some(name) => LiquidSettings::decode(name)
                .ok_or_else(|| structure_error(format!("unknown liquid settings '{name}'")))?,
        };
        Ok(Self {
            start_pool,
            start_jigsaw_name: string("start_jigsaw_name").map(normalize),
            max_depth,
            start_height,
            expansion_hack: config
                .get("use_expansion_hack")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            project_to,
            max_distance,
            aliases,
            padding,
            liquid,
        })
    }
}

impl StructureGenerator for JigsawGenerator {
    #[allow(
        clippy::too_many_lines,
        reason = "mirrors JigsawPlacement.addPieces step by step"
    )]
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        let env = context.env;
        let heights = env.heights;
        let min_y = heights.min_y;
        let max_y = heights.min_y + heights.height - 1;
        let chunk = context.chunk;
        let height = self.start_height.sample(&mut context.random, heights);
        let position = BlockPos::new(chunk.x * 16, height, chunk.z * 16);
        let lookup = AliasLookup::create(&self.aliases, position, env.seed);

        let center_rotation = Rotation::random(&mut context.random);
        let center_pool =
            pool::pool(lookup.lookup(&self.start_pool)).or_else(|| pool::pool(&self.start_pool))?;
        let center_element = center_pool.random_template(&mut context.random)?;
        if center_element.is_empty() {
            return None;
        }
        let anchored = match &self.start_jigsaw_name {
            Some(name) => {
                center_element
                    .shuffled_jigsaws(position, center_rotation, &mut context.random)
                    .into_iter()
                    .find(|jigsaw| &jigsaw.name == name)?
                    .pos
            }
            None => position,
        };
        let local_anchor = (
            anchored.x - position.x,
            anchored.y - position.y,
            anchored.z - position.z,
        );
        let adjusted = BlockPos::new(
            position.x - local_anchor.0,
            position.y - local_anchor.1,
            position.z - local_anchor.2,
        );
        let mut center = JigsawPiece::new(
            Arc::clone(&center_element),
            adjusted,
            center_element.ground_level_delta(),
            center_rotation,
            center_element.bounding_box(adjusted, center_rotation),
            self.liquid,
        );
        let bbox = center.header().bbox;
        let center_x = i32::midpoint(bbox.max_x, bbox.min_x);
        let center_z = i32::midpoint(bbox.max_z, bbox.min_z);
        let bottom_y = match self.project_to {
            None => adjusted.y,
            Some(kind) => {
                if !context.could_structure_exist_in_column(center_x, center_z, min_y, max_y) {
                    return None;
                }
                position.y + env.first_free_height(center_x, center_z, kind)
            }
        };
        let old_ground_y = bbox.min_y + center.ground_level_delta;
        center.move_by(0, bottom_y - old_ground_y, 0);
        let center_bb = center.header().bbox;
        if let Some((bottom, top)) = self.padding
            && (center_bb.min_y < min_y + bottom || center_bb.max_y > max_y - top)
        {
            return None;
        }
        let center_y = bottom_y + local_anchor.1;
        let (horizontal, vertical) = self.max_distance;
        let (pad_bottom, pad_top) = self.padding.unwrap_or((0, 0));
        Some(GenerationStub {
            position: BlockPos::new(center_x, center_y, center_z),
            generator: Box::new(
                move |builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>| {
                    if self.max_depth <= 0 {
                        return;
                    }
                    let env = context.env;
                    let mut outer = FreeSpace::new(
                        (
                            center_x - horizontal,
                            (center_y - vertical).max(min_y + pad_bottom),
                            center_z - horizontal,
                        ),
                        (
                            center_x + horizontal + 1,
                            (center_y + vertical + 1).min(max_y + 1 - pad_top),
                            center_z + horizontal + 1,
                        ),
                    );
                    outer.remove(center_bb);
                    let mut placer = Placer::new(
                        &env,
                        self.max_depth,
                        self.expansion_hack,
                        &lookup,
                        self.liquid,
                        center,
                    );
                    placer.run(&outer.shared(), &mut context.random);
                    for piece in placer.pieces {
                        builder.add(Box::new(piece));
                    }
                },
            ),
        })
    }
}

#[cfg(test)]
mod tests;
