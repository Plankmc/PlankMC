//! Support and sturdy-face queries over the extracted shapes (BI §4.6).
//!
//! The data probe recorded, per state, `isFaceSturdy` for six faces and three support types
//! and the collision, outline, occlusion and support shapes. These helpers answer the
//! questions placement and `canSurvive` ask: whether a face holds a torch (`CENTER`), a
//! bell or lantern (`FULL`), a rail or carpet-like block (`RIGID`), whether a shape is a full
//! cube and whether a face of a shape is full.
//!
//! States marked dynamic by the probe (`plank_data::physics::DYNAMIC_*`) carry vanilla's
//! answer for an empty level at the origin; the few blocks whose support depends on their
//! surroundings must be special-cased by their family.

use plank_data::physics::{self, SupportType};
use plank_data::shapes::{Aabb, FULL_SHAPE, Face};
use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `isFaceSturdy(face, support)` of a state; unknown states are not sturdy.
pub fn is_face_sturdy(state: u16, face: Face, support: SupportType) -> bool {
    physics::state(state).is_some_and(|p| p.is_face_sturdy(face, support))
}

/// `isFaceSturdy` of the block at `pos`.
pub fn is_face_sturdy_at(
    world: &dyn BlockWorld,
    pos: BlockPos,
    face: Face,
    support: SupportType,
) -> bool {
    is_face_sturdy(world.state(pos), face, support)
}

/// `Block.canSupportCenter(level, pos, face)`: the face of the block at `pos` can hold a
/// block in its centre (torches, hanging lanterns, ...).
pub fn can_support_center(world: &dyn BlockWorld, pos: BlockPos, face: Face) -> bool {
    is_face_sturdy_at(world, pos, face, SupportType::Center)
}

/// `Block.canSupportRigidBlock(level, pos)`: the top face of the block at `pos` is rigid
/// (rails, redstone wire, carpets of some kinds).
pub fn can_support_rigid_block(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    is_face_sturdy_at(world, pos, Face::Up, SupportType::Rigid)
}

/// `isCollisionShapeFullBlock`.
pub fn is_collision_shape_full_block(state: u16) -> bool {
    physics::state(state).is_some_and(|p| p.full_collision)
}

/// The outline shape (`BlockState.getShape`), empty for unknown states.
pub fn outline_shape(state: u16) -> &'static [Aabb] {
    physics::state(state).map_or(&[], physics::StatePhysics::outline_shape)
}

/// The support shape (`getBlockSupportShape`), empty for unknown states.
pub fn support_shape(state: u16) -> &'static [Aabb] {
    physics::state(state).map_or(&[], physics::StatePhysics::support_shape)
}

/// The collision shape, empty for unknown states.
pub fn collision_shape(state: u16) -> &'static [Aabb] {
    physics::state(state).map_or(&[], physics::StatePhysics::collision_shape)
}

/// `CampfireBlock.isLitCampfire`: a `#minecraft:campfires` block with `lit=true` (26.4
/// reads the property or false; every campfire state has it).
pub fn is_lit_campfire(state: u16) -> bool {
    crate::blocks::families::state::in_static_tag(state, "minecraft:campfires")
        && crate::blocks::families::state::get_bool(state, "lit")
}

/// Whether `state`'s collision shape meets the virtual smoke post
/// (`CampfireBlock.SHAPE_VIRTUAL_POST`, `Block.column(4, 0, 16)`): x/z in [0.25, 0.75], y in
/// [0, 1].
pub fn smoke_blocked(state: u16) -> bool {
    collision_shape(state).iter().any(|b| {
        b[0] < 0.75 && b[3] > 0.25 && b[1] < 1.0 && b[4] > 0.0 && b[2] < 0.75 && b[5] > 0.25
    })
}

/// Whether the support shape of `state` is the full cube.
pub fn is_support_full_block(state: u16) -> bool {
    physics::state(state)
        .is_some_and(|p| p.support == FULL_SHAPE || is_shape_full_block(p.support_shape()))
}

/// `Block.isShapeFullBlock(shape)`: the boxes fill exactly the unit cube.
pub fn is_shape_full_block(shape: &[Aabb]) -> bool {
    let inside = shape.iter().all(|b| {
        b[0] >= 0.0 && b[1] >= 0.0 && b[2] >= 0.0 && b[3] <= 1.0 && b[4] <= 1.0 && b[5] <= 1.0
    });
    inside && covers_cube(shape)
}

/// `Block.isFaceFull(shape, face)`: the part of the shape lying on the `face` side of the unit
/// cube covers the whole face.
pub fn is_face_full(shape: &[Aabb], face: Face) -> bool {
    // For each face: the axis normal to it, whether it is the max side, and the two axes of
    // the face plane.
    let (normal, max_side, u, v) = match face {
        Face::Down => (1, false, 0, 2),
        Face::Up => (1, true, 0, 2),
        Face::North => (2, false, 0, 1),
        Face::South => (2, true, 0, 1),
        Face::West => (0, false, 2, 1),
        Face::East => (0, true, 2, 1),
    };
    let rects: Vec<[f64; 4]> = shape
        .iter()
        .filter(|b| {
            if max_side {
                b[normal + 3] >= 1.0
            } else {
                b[normal] <= 0.0
            }
        })
        .map(|b| [b[u], b[v], b[u + 3], b[v + 3]])
        .collect();
    covers_square(&rects)
}

/// Whether axis-aligned rectangles `[u0, v0, u1, v1]` cover the unit square, exactly
/// (coordinate compression over the rectangle edges).
fn covers_square(rects: &[[f64; 4]]) -> bool {
    let mut us = vec![0.0, 1.0];
    let mut vs = vec![0.0, 1.0];
    for r in rects {
        us.extend([r[0].clamp(0.0, 1.0), r[2].clamp(0.0, 1.0)]);
        vs.extend([r[1].clamp(0.0, 1.0), r[3].clamp(0.0, 1.0)]);
    }
    for list in [&mut us, &mut vs] {
        list.sort_by(f64::total_cmp);
        list.dedup();
    }
    us.windows(2).all(|du| {
        vs.windows(2).all(|dv| {
            let (cu, cv) = (f64::midpoint(du[0], du[1]), f64::midpoint(dv[0], dv[1]));
            rects
                .iter()
                .any(|r| r[0] <= cu && cu <= r[2] && r[1] <= cv && cv <= r[3])
        })
    })
}

/// Whether boxes cover the unit cube (coordinate compression over the box faces).
fn covers_cube(boxes: &[Aabb]) -> bool {
    let mut axes: [Vec<f64>; 3] = [vec![0.0, 1.0], vec![0.0, 1.0], vec![0.0, 1.0]];
    for b in boxes {
        for (axis, list) in axes.iter_mut().enumerate() {
            list.extend([b[axis].clamp(0.0, 1.0), b[axis + 3].clamp(0.0, 1.0)]);
        }
    }
    for list in &mut axes {
        list.sort_by(f64::total_cmp);
        list.dedup();
    }
    let [xs, ys, zs] = &axes;
    xs.windows(2).all(|dx| {
        ys.windows(2).all(|dy| {
            zs.windows(2).all(|dz| {
                let c = [
                    f64::midpoint(dx[0], dx[1]),
                    f64::midpoint(dy[0], dy[1]),
                    f64::midpoint(dz[0], dz[1]),
                ];
                boxes
                    .iter()
                    .any(|b| (0..3).all(|a| b[a] <= c[a] && c[a] <= b[a + 3]))
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::blocks::{block, default_state};

    fn state(name: &str) -> u16 {
        default_state(name).unwrap()
    }

    fn state_with(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(name).unwrap().state_with(properties).unwrap()
    }

    #[test]
    fn sturdy_faces_of_common_blocks() {
        let stone = state("minecraft:stone");
        for face in Face::ALL {
            for support in [SupportType::Full, SupportType::Center, SupportType::Rigid] {
                assert!(is_face_sturdy(stone, face, support));
                assert!(!is_face_sturdy(0, face, support));
            }
        }
        let bottom = state_with("minecraft:stone_slab", &[("type", "bottom")]);
        assert!(is_face_sturdy(bottom, Face::Down, SupportType::Full));
        assert!(!is_face_sturdy(bottom, Face::Up, SupportType::Full));
        assert!(!is_face_sturdy(bottom, Face::North, SupportType::Full));
        let top = state_with("minecraft:stone_slab", &[("type", "top")]);
        assert!(is_face_sturdy(top, Face::Up, SupportType::Center));
        // A fence post holds a torch on top but is not a full face.
        let fence = state("minecraft:oak_fence");
        assert!(is_face_sturdy(fence, Face::Up, SupportType::Center));
        assert!(!is_face_sturdy(fence, Face::Up, SupportType::Full));
    }

    #[test]
    fn full_blocks_and_faces() {
        assert!(is_collision_shape_full_block(state("minecraft:stone")));
        assert!(!is_collision_shape_full_block(state("minecraft:oak_fence")));
        assert!(is_support_full_block(state("minecraft:stone")));
        assert!(!is_support_full_block(0));
        assert!(is_shape_full_block(&[[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]));
        // Two halves make a cube.
        let halves = [
            [0.0, 0.0, 0.0, 1.0, 0.5, 1.0],
            [0.0, 0.5, 0.0, 1.0, 1.0, 1.0],
        ];
        assert!(is_shape_full_block(&halves));
        assert!(!is_shape_full_block(&halves[..1]));
        assert!(!is_shape_full_block(&[]));
        assert!(is_face_full(&halves[..1], Face::Down));
        assert!(!is_face_full(&halves[..1], Face::Up));
        assert!(!is_face_full(&halves[..1], Face::North));
        assert!(is_face_full(&halves, Face::East));
        let post = [[0.375, 0.0, 0.375, 0.625, 1.0, 0.625]];
        assert!(!is_face_full(&post, Face::Up));
        assert_eq!(collision_shape(0).len(), 0);
        assert_eq!(support_shape(state("minecraft:stone")).len(), 1);
    }
}
