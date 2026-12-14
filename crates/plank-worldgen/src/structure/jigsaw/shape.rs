//! The free space a jigsaw placer may still fill (`JigsawPlacement`'s `VoxelShape`s).
//!
//! Vanilla keeps the free space as a voxel shape: an outer box with placed boxes cut out
//! (`Shapes.join(..., ONLY_FIRST)`), and accepts a candidate box when the candidate shrunk by
//! 0.25 on every side is not partly outside that shape (`joinIsNotEmpty(free, candidate,
//! ONLY_SECOND)` is false). Every box involved has integer corners, so the shape is always a
//! set of whole blocks, and a box shrunk by a quarter block touches exactly the blocks of the
//! box itself. The free space is therefore "an outer box minus a list of boxes", and a
//! candidate fits when all of its blocks are inside the outer box and none of its blocks is in
//! a cut out box. This is exact integer logic with the same answers as the voxel join.

use std::cell::RefCell;
use std::rc::Rc;

use crate::structure::bbox::BoundingBox;

/// A free space: the blocks of an outer box (half-open `[min, max)` on each axis, possibly
/// empty) that are in none of the removed boxes.
#[derive(Debug, Clone)]
pub(crate) struct FreeSpace {
    min: (i32, i32, i32),
    max: (i32, i32, i32),
    removed: Vec<BoundingBox>,
}

/// A free space shared between pieces (vanilla's `MutableObject<VoxelShape>`): siblings and
/// descendants placed against the same space see each other's cuts.
pub(crate) type SharedSpace = Rc<RefCell<FreeSpace>>;

impl FreeSpace {
    /// The blocks with `min <= pos < max` on each axis (empty when any `max <= min`).
    pub(crate) const fn new(min: (i32, i32, i32), max: (i32, i32, i32)) -> Self {
        Self {
            min,
            max,
            removed: Vec::new(),
        }
    }

    /// The blocks of `bbox` (`Shapes.create(AABB.of(bbox))`).
    pub(crate) const fn of_box(bbox: &BoundingBox) -> Self {
        Self::new(
            (bbox.min_x, bbox.min_y, bbox.min_z),
            (bbox.max_x + 1, bbox.max_y + 1, bbox.max_z + 1),
        )
    }

    /// This space, shared.
    pub(crate) fn shared(self) -> SharedSpace {
        Rc::new(RefCell::new(self))
    }

    /// Whether every block of `bbox` is free (the 0.25-deflated box is inside the shape).
    pub(crate) fn fits(&self, bbox: &BoundingBox) -> bool {
        let inside = bbox.min_x >= self.min.0
            && bbox.min_y >= self.min.1
            && bbox.min_z >= self.min.2
            && bbox.max_x < self.max.0
            && bbox.max_y < self.max.1
            && bbox.max_z < self.max.2;
        inside && !self.removed.iter().any(|cut| cut.intersects(bbox))
    }

    /// Removes the blocks of `bbox` (`join(free, box, ONLY_FIRST)`).
    pub(crate) fn remove(&mut self, bbox: BoundingBox) {
        self.removed.push(bbox);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_inside_and_outside_cuts() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut space = FreeSpace::new((0, 0, 0), (10, 10, 10));
        assert!(space.fits(&BoundingBox::new(0, 0, 0, 9, 9, 9)));
        assert!(!space.fits(&BoundingBox::new(0, 0, 0, 10, 9, 9)));
        assert!(!space.fits(&BoundingBox::new(-1, 0, 0, 3, 3, 3)));
        space.remove(BoundingBox::new(2, 2, 2, 4, 4, 4));
        assert!(!space.fits(&BoundingBox::new(4, 4, 4, 5, 5, 5)));
        assert!(space.fits(&BoundingBox::new(5, 5, 5, 6, 6, 6)));
        assert!(space.fits(&BoundingBox::new(0, 0, 0, 1, 9, 9)));
    }

    #[test]
    fn an_empty_outer_box_holds_nothing() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let space = FreeSpace::new((0, 5, 0), (10, 5, 10));
        assert!(!space.fits(&BoundingBox::new(1, 5, 1, 1, 5, 1)));
    }
}
