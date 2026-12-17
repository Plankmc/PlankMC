//! Queries over the saved bounding boxes of structure starts (M11b structure spawn overrides).
//!
//! A chunk's `structures` compound holds the starts that begin in it (`starts`, keyed by
//! structure id) and the chunks whose starts reach it (`References`, packed chunk positions).
//! These functions read that saved form directly, so natural spawning can ask "is this position
//! inside a structure?" without loading or generating any chunk:
//!
//! * a start is **valid** when at least one of its pieces (`Children`) has a readable `BB`
//!   (vanilla drops a piece it cannot load, and a start without pieces is invalid) and, in
//!   26.3 only, its id is neither missing nor `INVALID`: 26.3 keeps the id inside the start and
//!   marks a tried chunk with `{id: "INVALID"}`, 26.4 takes the structure from the `starts`
//!   map key and drops a start with no pieces when it loads it;
//! * a piece's `BB` is six ints, `[min x, min y, min z, max x, max y, max z]`, inclusive;
//!   inverted bounds are reordered (as vanilla's bounding box does when it reads them) and any
//!   other shape skips the piece;
//! * the start's **bounding box** encloses every piece, grown on every side by the structure's
//!   terrain-adaptation margin (12 for any adaptation, 0 for none).

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, ChunkPos};

/// The saved id of an invalid structure start.
pub const INVALID_START: &str = "INVALID";

/// How far a structure reference may be from the chunk that holds it (chessboard distance in
/// chunks); farther references are discarded when a chunk is read, as vanilla does.
pub const MAX_REFERENCE_DISTANCE: u32 = 8;

/// The margin a start's bounding box grows by when its structure adapts the terrain.
pub const TERRAIN_ADAPTATION_MARGIN: i32 = 12;

/// An inclusive block box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundingBox {
    /// The lowest corner.
    pub min: [i32; 3],
    /// The highest corner.
    pub max: [i32; 3],
}

impl BoundingBox {
    /// Reads a saved `BB`: six ints, reordered when a minimum exceeds its maximum. Anything
    /// else is `None`.
    pub fn from_saved(tag: &Tag) -> Option<Self> {
        let Tag::IntArray(values) = tag else {
            return None;
        };
        let [x0, y0, z0, x1, y1, z1] = values.as_slice() else {
            return None;
        };
        Some(Self {
            min: [*x0.min(x1), *y0.min(y1), *z0.min(z1)],
            max: [*x0.max(x1), *y0.max(y1), *z0.max(z1)],
        })
    }

    /// Whether `pos` lies inside, faces included.
    pub fn contains(&self, pos: BlockPos) -> bool {
        let point = [pos.x, pos.y, pos.z];
        (0..3).all(|axis| self.min[axis] <= point[axis] && point[axis] <= self.max[axis])
    }

    /// The box grown by `margin` on every side (saturating).
    #[must_use]
    pub fn inflated(&self, margin: i32) -> Self {
        Self {
            min: self.min.map(|value| value.saturating_sub(margin)),
            max: self.max.map(|value| value.saturating_add(margin)),
        }
    }

    /// The smallest box holding both.
    #[must_use]
    pub fn encapsulate(&self, other: &Self) -> Self {
        Self {
            min: std::array::from_fn(|axis| self.min[axis].min(other.min[axis])),
            max: std::array::from_fn(|axis| self.max[axis].max(other.max[axis])),
        }
    }
}

/// The readable piece boxes of a saved start, in `Children` order.
pub fn piece_boxes(start: &Compound) -> impl Iterator<Item = BoundingBox> + '_ {
    start
        .list("Children")
        .unwrap_or(&[])
        .iter()
        .filter_map(|child| BoundingBox::from_saved(child.as_compound()?.get("BB")?))
}

/// Whether the saved start is a valid one (`StructureStart.isValid` after loading).
///
/// 26.3 requires the start's own `id` (present, not empty and not [`INVALID_START`]); 26.4
/// has no id in the start (the `starts` map key names the structure) and no `INVALID` text,
/// so an upgraded 26.3 tag is judged by its pieces alone, like `StructureStart.load`.
pub fn is_valid(start: &Compound) -> bool {
    let identified = plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4)
        || start
            .string("id")
            .is_some_and(|id| !id.is_empty() && id != INVALID_START);
    identified && piece_boxes(start).next().is_some()
}

/// `StructureManager.structureHasPieceAt`: a valid start with a piece containing `pos`.
pub fn has_piece_at(start: &Compound, pos: BlockPos) -> bool {
    is_valid(start) && piece_boxes(start).any(|piece| piece.contains(pos))
}

/// `StructureStart.getBoundingBox`: every piece enclosed, grown by `margin` (see
/// [`TERRAIN_ADAPTATION_MARGIN`]); `None` for an invalid start.
pub fn bounding_box(start: &Compound, margin: i32) -> Option<BoundingBox> {
    if !is_valid(start) {
        return None;
    }
    piece_boxes(start)
        .reduce(|all, piece| all.encapsulate(&piece))
        .map(|all| all.inflated(margin))
}

/// Whether a valid start's bounding box (grown by `margin`) contains `pos`.
pub fn bounding_box_contains(start: &Compound, pos: BlockPos, margin: i32) -> bool {
    bounding_box(start, margin).is_some_and(|bounds| bounds.contains(pos))
}

/// The start chunks a chunk at `holder` references for structure `name`, as vanilla keeps
/// them after reading: the long array's packed positions within
/// [`MAX_REFERENCE_DISTANCE`] chunks, in saved order. Anything but a long array is empty.
pub fn references<'a>(
    structures: &'a Compound,
    name: &str,
    holder: ChunkPos,
) -> impl Iterator<Item = ChunkPos> + 'a {
    structures
        .compound("References")
        .and_then(|references| references.long_array(name))
        .unwrap_or(&[])
        .iter()
        .map(|&packed| unpack(packed))
        .filter(move |start| start.chebyshev_distance(holder) <= MAX_REFERENCE_DISTANCE)
}

/// The saved start of structure `name` in a chunk's `structures` compound.
pub fn start<'a>(structures: &'a Compound, name: &str) -> Option<&'a Compound> {
    structures.compound("starts")?.compound(name)
}

/// `ChunkPos.unpack`: the low 32 bits are x, the high 32 bits z.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the two halves of a packed chunk position"
)]
const fn unpack(packed: i64) -> ChunkPos {
    ChunkPos::new(packed as i32, (packed >> 32) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(bounds: Vec<i32>) -> Tag {
        Tag::Compound(Compound::new().with("BB", Tag::IntArray(bounds)))
    }

    fn start(id: &str, pieces: Vec<Tag>) -> Compound {
        Compound::new()
            .with("id", id)
            .with("Children", Tag::List(pieces))
    }

    #[test]
    fn structure_bounds_distinguish_piece_and_full_bounds() {
        let start = start(
            "minecraft:fortress",
            vec![
                piece(vec![0, 20, 0, 4, 24, 4]),
                piece(vec![10, 20, 0, 14, 24, 4]),
            ],
        );
        assert!(has_piece_at(&start, BlockPos::new(4, 24, 4)));
        assert!(!has_piece_at(&start, BlockPos::new(7, 22, 2)));
        assert!(bounding_box_contains(&start, BlockPos::new(7, 22, 2), 0));
        assert!(!bounding_box_contains(&start, BlockPos::new(-1, 22, 2), 0));
        assert!(!bounding_box_contains(&start, BlockPos::new(15, 22, 2), 0));
        assert_eq!(
            bounding_box(&start, 0),
            Some(BoundingBox {
                min: [0, 20, 0],
                max: [14, 24, 4]
            })
        );
    }

    #[test]
    fn structure_bounds_terrain_adaptation_grows_only_the_full_box() {
        let start = start(
            "minecraft:pillager_outpost",
            vec![piece(vec![0, 60, 0, 9, 70, 9])],
        );
        let edge = BlockPos::new(21, 48, -12);
        assert!(!bounding_box_contains(&start, edge, 0));
        assert!(bounding_box_contains(
            &start,
            edge,
            TERRAIN_ADAPTATION_MARGIN
        ));
        assert!(!bounding_box_contains(&start, BlockPos::new(22, 60, 0), 12));
        assert!(!has_piece_at(&start, edge));
    }

    #[test]
    fn structure_bounds_invalid_and_malformed_starts_contain_nothing() {
        let origin = BlockPos::new(1, 1, 1);
        let invalid = Compound::new().with("id", INVALID_START);
        let no_id =
            Compound::new().with("Children", Tag::List(vec![piece(vec![0, 0, 0, 2, 2, 2])]));
        let no_children = Compound::new().with("id", "minecraft:monument");
        let unreadable = start(
            "minecraft:monument",
            vec![
                piece(vec![0, 0, 0]),
                Tag::Compound(Compound::new().with("BB", Tag::Int(3))),
                Tag::Int(7),
            ],
        );
        for bad in [&invalid, &no_id, &no_children, &unreadable] {
            assert!(!is_valid(bad), "{bad:?}");
            assert!(!has_piece_at(bad, origin));
            assert!(!bounding_box_contains(bad, origin, 12));
            assert_eq!(bounding_box(bad, 0), None);
        }
        // Unreadable pieces are skipped; the readable one still counts.
        let mixed = start(
            "minecraft:monument",
            vec![piece(vec![5, 5]), piece(vec![0, 0, 0, 2, 2, 2])],
        );
        assert!(is_valid(&mixed));
        assert!(has_piece_at(&mixed, origin));
    }

    /// 26.4 saved starts carry no id (the `starts` map key names the structure), so the pieces
    /// alone decide; 26.3 still needs the id and the `INVALID` text still marks a tried chunk.
    #[test]
    fn structure_bounds_require_the_id_only_in_26_3() {
        use plank_data::GameVersion;

        let origin = BlockPos::new(1, 1, 1);
        let pieces_only =
            Compound::new().with("Children", Tag::List(vec![piece(vec![0, 0, 0, 2, 2, 2])]));
        for (version, valid) in [(GameVersion::V26_3, false), (GameVersion::V26_4, true)] {
            plank_data::game_data::with_version(version, || {
                assert_eq!(is_valid(&pieces_only), valid, "{version}");
                assert_eq!(has_piece_at(&pieces_only, origin), valid, "{version}");
                assert_eq!(
                    bounding_box_contains(&pieces_only, origin, 12),
                    valid,
                    "{version}"
                );
            });
        }
        // An `INVALID` start has no pieces in either version, so 26.4 drops it too.
        let invalid = Compound::new().with("id", INVALID_START);
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            plank_data::game_data::with_version(version, || {
                assert!(!is_valid(&invalid), "{version}");
                assert_eq!(bounding_box(&invalid, 0), None, "{version}");
            });
        }
    }

    #[test]
    fn structure_bounds_reorder_inverted_piece_bounds() {
        let start = start("minecraft:swamp_hut", vec![piece(vec![4, 70, 4, 0, 64, 0])]);
        assert!(has_piece_at(&start, BlockPos::new(2, 66, 3)));
        assert_eq!(
            bounding_box(&start, 0),
            Some(BoundingBox {
                min: [0, 64, 0],
                max: [4, 70, 4]
            })
        );
    }

    #[test]
    fn structure_references_unpack_and_drop_far_starts() {
        let near = ChunkPos::new(-3, 5);
        let far = ChunkPos::new(10, 0);
        let structures = Compound::new().with(
            "References",
            Compound::new()
                .with(
                    "minecraft:monument",
                    Tag::LongArray(vec![near.pack(), far.pack()]),
                )
                .with("minecraft:fortress", Tag::Int(1)),
        );
        let holder = ChunkPos::new(0, 0);
        assert_eq!(
            references(&structures, "minecraft:monument", holder).collect::<Vec<_>>(),
            vec![near]
        );
        assert_eq!(
            references(&structures, "minecraft:fortress", holder).count(),
            0
        );
        assert_eq!(
            references(&structures, "minecraft:swamp_hut", holder).count(),
            0
        );
    }
}
