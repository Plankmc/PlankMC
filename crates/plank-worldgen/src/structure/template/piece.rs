//! `TemplateStructurePiece`: the base of the legacy template pieces (igloo, shipwreck, ocean
//! ruin, ruined portal, woodland mansion). A piece type keeps a [`TemplatePiece`] next to its
//! [`PieceHeader`] and calls [`TemplatePiece::post_process`] with its data marker handler.

use std::sync::Arc;

use plank_nbt::Compound;
use plank_types::BlockPos;

use super::{
    BoundingBox, PlaceSettings, PlacedEntity, Template, data_markers, jigsaw_block, place_in_world,
    structure_block_id, template,
};
use crate::feature::FeatureError;
use crate::structure::types::{PieceHeader, PostProcessContext};

/// What a template piece stores (`templateName`, `template`, `placeSettings`,
/// `templatePosition`).
#[derive(Debug, Clone)]
pub(crate) struct TemplatePiece {
    /// `templateName` (the `Template` NBT field).
    pub(crate) template_name: String,
    pub(crate) template: Arc<Template>,
    pub(crate) settings: PlaceSettings,
    /// `templatePosition` (`TPX`, `TPY`, `TPZ`).
    pub(crate) position: BlockPos,
}

impl TemplatePiece {
    /// The template `id` placed at `position` with `settings`; the piece's bounding box is
    /// [`TemplatePiece::bounding_box`].
    pub(crate) fn new(
        id: &str,
        settings: PlaceSettings,
        position: BlockPos,
    ) -> Result<Self, FeatureError> {
        Ok(Self {
            template_name: id.to_owned(),
            template: template(id)?,
            settings,
            position,
        })
    }

    /// `template.getBoundingBox(placeSettings, templatePosition)`.
    pub(crate) fn bounding_box(&self) -> BoundingBox {
        self.template
            .bounding_box_for(&self.settings, self.position)
    }

    /// A header for a piece of `kind`: the template's box and orientation north
    /// (`setOrientation(NORTH)`; the rotation comes from the settings).
    pub(crate) fn header(&self, kind: &'static str, gen_depth: i32) -> PieceHeader {
        let mut header = PieceHeader::new(kind, gen_depth, self.bounding_box());
        header.set_orientation(Some(plank_game::world::Direction::North));
        header
    }

    /// `addAdditionalSaveData`: `TPX`, `TPY`, `TPZ` and `Template`.
    pub(crate) fn save(&self, tag: &mut Compound) {
        tag.insert("TPX", self.position.x);
        tag.insert("TPY", self.position.y);
        tag.insert("TPZ", self.position.z);
        tag.insert("Template", self.template_name.as_str());
    }

    /// `move(dx, dy, dz)` for the template position (the header moves its box).
    pub(crate) const fn move_by(&mut self, dx: i32, dy: i32, dz: i32) {
        self.position = BlockPos::new(
            self.position.x + dx,
            self.position.y + dy,
            self.position.z + dz,
        );
    }

    /// `postProcess`: places the template clipped to the chunk with update flags 2, then (when
    /// something was placed) hands each data marker's metadata and position to `on_marker`
    /// and sets each jigsaw block to its `final_state` (air when it does not parse). Returns
    /// the placed entities.
    pub(crate) fn post_process(
        &mut self,
        header: &mut PieceHeader,
        context: &mut PostProcessContext<'_, '_>,
        mut on_marker: impl FnMut(&str, BlockPos, &mut PostProcessContext<'_, '_>),
    ) -> Vec<PlacedEntity> {
        self.settings.bounds = Some(context.chunk_box);
        header.bbox = self.bounding_box();
        let placement = place_in_world(
            context.level,
            &self.template,
            self.position,
            context.reference_pos,
            &self.settings,
            context.random,
            2,
        );
        if !placement.placed {
            return placement.entities;
        }
        let markers = self.template.filter_blocks(
            self.position,
            &self.settings,
            structure_block_id(),
            context.random,
        );
        for (metadata, pos) in data_markers(&markers) {
            on_marker(&metadata, pos, context);
        }
        let jigsaws = self.template.filter_blocks(
            self.position,
            &self.settings,
            super::jigsaw_block_id(),
            context.random,
        );
        for jigsaw in jigsaws {
            if let Some(nbt) = &jigsaw.nbt {
                let text = nbt.string("final_state").unwrap_or("minecraft:air");
                let state = jigsaw_block::parse_state(text).unwrap_or_else(super::air);
                context.level.set_block(jigsaw.pos, state, 3);
            }
        }
        placement.entities
    }
}
