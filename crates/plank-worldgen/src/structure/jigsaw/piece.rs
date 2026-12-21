//! `PoolElementStructurePiece` (`minecraft:jigsaw`): one placed pool element with its
//! position, rotation, ground-level delta and the junctions to its neighbours.

use std::sync::Arc;

use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use crate::structure::bbox::BoundingBox;
use crate::structure::template::LiquidSettings;
use crate::structure::types::{
    JigsawJunction, JigsawPieceView, Piece, PieceHeader, PostProcessContext, Rotation,
};

use super::element::PoolElement;

/// The piece type id.
pub(crate) const JIGSAW_PIECE: &str = "minecraft:jigsaw";

/// A placed pool element.
#[derive(Debug)]
pub(crate) struct JigsawPiece {
    header: PieceHeader,
    pub(crate) element: Arc<PoolElement>,
    /// `position` (`PosX`, `PosY`, `PosZ`): where the element's template origin goes.
    pub(crate) position: BlockPos,
    /// `groundLevelDelta`.
    pub(crate) ground_level_delta: i32,
    pub(crate) rotation: Rotation,
    pub(crate) junctions: Vec<JigsawJunction>,
    pub(crate) liquid: LiquidSettings,
    /// `PoolElementStructurePiece.place`'s keep-jigsaws (a block's generate button may
    /// ask for standing jigsaws; structure generation never does).
    pub(crate) keep_jigsaws: bool,
}

impl JigsawPiece {
    /// A piece of `element` at `position` with `bbox` (generation depth 0, no orientation).
    pub(crate) fn new(
        element: Arc<PoolElement>,
        position: BlockPos,
        ground_level_delta: i32,
        rotation: Rotation,
        bbox: BoundingBox,
        liquid: LiquidSettings,
    ) -> Self {
        Self {
            header: PieceHeader::new(JIGSAW_PIECE, 0, bbox),
            element,
            position,
            ground_level_delta,
            rotation,
            junctions: Vec::new(),
            liquid,
            keep_jigsaws: false,
        }
    }
}

impl Piece for JigsawPiece {
    fn header(&self) -> &PieceHeader {
        &self.header
    }

    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.header
    }

    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let env = context.env;
        self.element.place(
            context.level,
            &env,
            self.position,
            context.reference_pos,
            self.rotation,
            context.chunk_box,
            context.random,
            self.liquid,
            self.keep_jigsaws,
        );
    }

    fn save(&self, tag: &mut Compound) {
        tag.insert("PosX", self.position.x);
        tag.insert("PosY", self.position.y);
        tag.insert("PosZ", self.position.z);
        tag.insert("ground_level_delta", self.ground_level_delta);
        tag.insert("pool_element", self.element.to_nbt());
        tag.insert("rotation", self.rotation.nbt_name());
        let junctions = self
            .junctions
            .iter()
            .map(|junction| {
                Tag::Compound(
                    Compound::new()
                        .with("source_x", junction.source_x)
                        .with("source_ground_y", junction.source_ground_y)
                        .with("source_z", junction.source_z)
                        .with("delta_y", junction.delta_y)
                        .with("dest_proj", junction.dest_projection.name()),
                )
            })
            .collect();
        tag.insert("junctions", Tag::List(junctions));
        if self.liquid != LiquidSettings::ApplyWaterlogging {
            tag.insert("liquid_settings", self.liquid.name());
        }
    }

    fn move_by(&mut self, dx: i32, dy: i32, dz: i32) {
        self.header.bbox.move_by(dx, dy, dz);
        self.position = BlockPos::new(
            self.position.x + dx,
            self.position.y + dy,
            self.position.z + dz,
        );
    }

    fn jigsaw(&self) -> Option<JigsawPieceView<'_>> {
        Some(JigsawPieceView {
            projection: self.element.projection,
            ground_level_delta: self.ground_level_delta,
            junctions: &self.junctions,
        })
    }
}
