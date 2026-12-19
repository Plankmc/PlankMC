// Portions ported from Starlight, part of Moonrise by Spottedleaf, as shipped in Paper 26.3
// (paper-server/patches/features/0003-Moonrise-optimisation-patches.patch).
// Copyright (c) Spottedleaf and the Paper contributors.
// Licensed under the GNU General Public License v3.0. See LICENSE and THIRD_PARTY_NOTICES.md.

//! Queue entries of the increase and decrease propagators.
//!
//! Ported from Starlight (Moonrise) by Spottedleaf, as shipped in Paper 26.3
//! (`0003-Moonrise-optimisation-patches.patch`), GPLv3.
//!
//! One entry is a `u64` (Starlight's `long`), laid out exactly like Starlight's:
//!
//! | Bits  | Content |
//! |-------|---------|
//! | 0–5   | x relative to the operation's centre block (+31) |
//! | 6–11  | z relative to the centre (+31) |
//! | 12–27 | y relative to `(minLightSection − 1) · 16` |
//! | 28–31 | light level (propagated, or the old level being removed) |
//! | 32–37 | directions still to visit, bit `i` = [`Direction::ALL`]`[i]` |
//! | 61    | [`FLAG_WRITE_LEVEL`] |
//! | 62    | [`FLAG_RECHECK_LEVEL`] |
//! | 63    | [`FLAG_SIDED`] |
//!
//! Both queues are FIFO vectors that grow while they are read (plain breadth-first search).

use super::table::Direction;

/// Mask of the encoded coordinate (bits 0–27).
pub(super) const COORDINATE_MASK: u64 = (1 << (6 + 6 + 16)) - 1;
/// Shift of the light level.
pub(super) const LEVEL_SHIFT: u32 = 6 + 6 + 16;
/// Shift of the direction set.
pub(super) const DIRECTIONS_SHIFT: u32 = 6 + 6 + 16 + 4;
/// Every direction.
pub(super) const ALL_DIRECTIONS: u64 = (1 << 6) - 1;

/// The increase must first write its level at the position (restores a source that a
/// decrease cleared).
pub(super) const FLAG_WRITE_LEVEL: u64 = 1 << 61;
/// The increase must first check that the position still holds its level, else it is
/// skipped.
pub(super) const FLAG_RECHECK_LEVEL: u64 = 1 << 62;
/// The block at the position may be conditionally opaque: its face toward each direction
/// must be tested.
pub(super) const FLAG_SIDED: u64 = 1 << 63;

/// The light level of an entry.
#[allow(clippy::cast_possible_truncation)] // masked to 4 bits
pub(super) const fn level(entry: u64) -> u8 {
    ((entry >> LEVEL_SHIFT) & 0xF) as u8
}

/// The direction set of an entry.
pub(super) const fn directions(entry: u64) -> u64 {
    (entry >> DIRECTIONS_SHIFT) & ALL_DIRECTIONS
}

/// The level and direction bits of an entry.
pub(super) const fn payload(level: u8, directions: u64) -> u64 {
    ((level as u64 & 0xF) << LEVEL_SHIFT) | ((directions & ALL_DIRECTIONS) << DIRECTIONS_SHIFT)
}

/// Every direction except `direction` (`everythingButThisDirection`).
pub(super) const fn all_but(direction: Direction) -> u64 {
    ALL_DIRECTIONS ^ (1 << direction.ordinal())
}

/// Every direction except the way back (`everythingButTheOppositeDirection`).
pub(super) const fn all_but_opposite(direction: Direction) -> u64 {
    ALL_DIRECTIONS ^ (1 << (direction.ordinal() ^ 1))
}

/// Only `direction`.
pub(super) const fn only(direction: Direction) -> u64 {
    1 << direction.ordinal()
}

/// The directions of a set, in Starlight's order (lowest bit first).
pub(super) fn iter(set: u64) -> impl Iterator<Item = Direction> {
    Direction::ALL
        .into_iter()
        .filter(move |direction| set & (1 << direction.ordinal()) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_starlight() {
        let entry = 0x00AB_CDEF | payload(13, all_but_opposite(Direction::PosX)) | FLAG_SIDED;
        assert_eq!(entry & COORDINATE_MASK, 0x00AB_CDEF);
        assert_eq!(level(entry), 13);
        // Coming from -X towards +X: everything but -X (bit 1).
        assert_eq!(directions(entry), 0b11_1101);
        assert_eq!(all_but(Direction::PosY), 0b10_1111);
        assert_eq!(only(Direction::NegZ), 0b00_1000);
        assert_eq!(FLAG_WRITE_LEVEL, i64::MIN.cast_unsigned() >> 2);
        assert_eq!(FLAG_RECHECK_LEVEL, i64::MIN.cast_unsigned() >> 1);
        assert_eq!(FLAG_SIDED, i64::MIN.cast_unsigned());
        let order: Vec<_> = iter(0b11_0101).collect();
        assert_eq!(
            order,
            [
                Direction::PosX,
                Direction::PosZ,
                Direction::PosY,
                Direction::NegY
            ]
        );
    }
}
