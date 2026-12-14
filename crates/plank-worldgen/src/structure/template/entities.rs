//! Template entities (`StructureTemplate.placeEntities`). Plank does not spawn them during
//! generation: each placed entity is returned as the NBT vanilla would load it from, with its
//! position, `block_pos` and yaw moved into the world, for the caller to store.

use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::BoundingBox;
use crate::structure::types::{Mirror, Rotation, transform_pos};

/// An entity of a template (`StructureEntityInfo`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EntityInfo {
    /// The exact position in the template.
    pub(crate) pos: (f64, f64, f64),
    /// The block position in the template (a painting's anchor, otherwise the block holding
    /// `pos`).
    pub(crate) block_pos: BlockPos,
    /// The saved entity.
    pub(crate) nbt: Compound,
}

/// An entity a template placement produced.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlacedEntity {
    /// The entity NBT, ready for `EntityType.create`: `Pos`, `Rotation` and `block_pos` moved
    /// into the world, `UUID` removed.
    pub(crate) nbt: Compound,
    /// The settings asked for `finalizeSpawn(STRUCTURE)` on mobs (jigsaw pieces).
    pub(crate) finalize_spawn: bool,
}

/// `StructureTemplate.transform(Vec3, mirror, rotation, pivot)`.
pub(crate) fn transform_vec(
    (x, y, z): (f64, f64, f64),
    mirror: Mirror,
    rotation: Rotation,
    pivot: BlockPos,
) -> (f64, f64, f64) {
    let (x, z) = match mirror {
        Mirror::LeftRight => (x, 1.0 - z),
        Mirror::FrontBack => (1.0 - x, z),
        Mirror::None => (x, z),
    };
    let (px, pz) = (f64::from(pivot.x), f64::from(pivot.z));
    match rotation {
        Rotation::Counterclockwise90 => (px - pz + z, y, px + pz + 1.0 - x),
        Rotation::Clockwise90 => (px + pz + 1.0 - z, y, pz - px + x),
        Rotation::Clockwise180 => (px + px + 1.0 - x, y, pz + pz + 1.0 - z),
        Rotation::None => (x, y, z),
    }
}

/// `Mth.wrapDegrees(float)`.
fn wrap_degrees(angle: f32) -> f32 {
    let mut angle = angle % 360.0;
    if angle >= 180.0 {
        angle -= 360.0;
    }
    if angle < -180.0 {
        angle += 360.0;
    }
    angle
}

/// The yaw `placeEntities` gives an entity loaded with yaw `y_rot`:
/// `entity.rotate(rotation) + (entity.mirror(mirror) - y_rot)` (the base `Entity` rules; no
/// template entity overrides them).
pub(crate) fn placed_yaw(y_rot: f32, rotation: Rotation, mirror: Mirror) -> f32 {
    let wrapped = wrap_degrees(y_rot);
    let rotated = match rotation {
        Rotation::Clockwise180 => wrapped + 180.0,
        Rotation::Counterclockwise90 => wrapped + 270.0,
        Rotation::Clockwise90 => wrapped + 90.0,
        Rotation::None => wrapped,
    };
    let mirrored = match mirror {
        Mirror::FrontBack => -wrapped,
        Mirror::LeftRight => 180.0 - wrapped,
        Mirror::None => wrapped,
    };
    rotated + (mirrored - y_rot)
}

/// The settings `placeEntities` reads.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EntityPlacement {
    pub(crate) position: BlockPos,
    pub(crate) mirror: Mirror,
    pub(crate) rotation: Rotation,
    pub(crate) pivot: BlockPos,
    pub(crate) bounds: Option<BoundingBox>,
    pub(crate) finalize_spawn: bool,
}

/// `placeEntities`: every template entity whose moved block position is inside the bounds.
pub(crate) fn place_entities(
    entities: &[EntityInfo],
    placement: EntityPlacement,
) -> Vec<PlacedEntity> {
    let EntityPlacement {
        position,
        mirror,
        rotation,
        pivot,
        bounds,
        finalize_spawn,
    } = placement;
    let mut placed = Vec::new();
    for entity in entities {
        let relative = transform_pos(
            (entity.block_pos.x, entity.block_pos.y, entity.block_pos.z),
            mirror,
            rotation,
            (pivot.x, pivot.y, pivot.z),
        );
        let block_pos = BlockPos::new(
            relative.0 + position.x,
            relative.1 + position.y,
            relative.2 + position.z,
        );
        if bounds.is_some_and(|bounds| !bounds.is_inside(block_pos)) {
            continue;
        }
        let mut nbt = entity.nbt.clone();
        let (x, y, z) = transform_vec(entity.pos, mirror, rotation, pivot);
        let pos = (
            x + f64::from(position.x),
            y + f64::from(position.y),
            z + f64::from(position.z),
        );
        nbt.insert(
            "Pos",
            Tag::List(vec![
                Tag::Double(pos.0),
                Tag::Double(pos.1),
                Tag::Double(pos.2),
            ]),
        );
        nbt.remove("UUID");
        if nbt.contains_key("block_pos") {
            nbt.insert(
                "block_pos",
                Tag::IntArray(vec![block_pos.x, block_pos.y, block_pos.z]),
            );
        }
        let (y_rot, x_rot) = match nbt.list("Rotation") {
            Some([yaw, pitch, ..]) => (
                yaw.to_float().unwrap_or(0.0),
                pitch.to_float().unwrap_or(0.0),
            ),
            _ => (0.0, 0.0),
        };
        if y_rot.is_finite() {
            let yaw = placed_yaw(y_rot, rotation, mirror);
            nbt.insert(
                "Rotation",
                Tag::List(vec![Tag::Float(yaw), Tag::Float(x_rot)]),
            );
        }
        placed.push(PlacedEntity {
            nbt,
            finalize_spawn,
        });
    }
    placed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaw_follows_rotation_and_mirror() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert!((placed_yaw(10.0, Rotation::Clockwise90, Mirror::None) - 100.0).abs() < 1e-6);
        // The rotation works on the wrapped yaw while the mirror term subtracts the raw one.
        assert!((placed_yaw(370.0, Rotation::None, Mirror::None) + 350.0).abs() < 1e-4);
        // Mirroring front to back negates the wrapped yaw.
        assert!((placed_yaw(30.0, Rotation::None, Mirror::FrontBack) + 30.0).abs() < 1e-6);
        assert!((placed_yaw(30.0, Rotation::None, Mirror::LeftRight) - 150.0).abs() < 1e-6);
    }

    #[test]
    fn entity_moves_with_the_template() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let info = EntityInfo {
            pos: (1.5, 0.0, 2.25),
            block_pos: BlockPos::new(1, 0, 2),
            nbt: Compound::new()
                .with("id", "minecraft:cushion")
                .with("UUID", vec![1, 2, 3, 4])
                .with("block_pos", vec![1, 0, 2])
                .with(
                    "Rotation",
                    Tag::List(vec![Tag::Float(0.0), Tag::Float(0.0)]),
                ),
        };
        let placed = place_entities(
            &[info],
            EntityPlacement {
                position: BlockPos::new(100, 64, 200),
                mirror: Mirror::None,
                rotation: Rotation::Clockwise90,
                pivot: BlockPos::new(0, 0, 0),
                bounds: None,
                finalize_spawn: true,
            },
        );
        let nbt = &placed[0].nbt;
        assert!(!nbt.contains_key("UUID"));
        assert_eq!(
            nbt.list("Pos"),
            Some(&[Tag::Double(98.75), Tag::Double(64.0), Tag::Double(201.5)][..])
        );
        assert_eq!(nbt.int_array("block_pos"), Some(&[98, 64, 201][..]));
        assert_eq!(
            nbt.list("Rotation"),
            Some(&[Tag::Float(90.0), Tag::Float(0.0)][..])
        );
    }
}
