//! `set_block` update flags (vanilla `Block.UPDATE_*`, BI §4.2) and the update limits.

use std::ops::{BitOr, BitOrAssign};

/// The flags of one `set_block` call: which side effects run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct UpdateFlags(pub u32);

impl UpdateFlags {
    /// No flag.
    pub const EMPTY: Self = Self(0);
    /// Neighbour updates (`neighborChanged`) and `affectNeighborsAfterRemoval` (1).
    pub const NEIGHBORS: Self = Self(1);
    /// Send the change to clients through the chunk broadcast (2).
    pub const CLIENTS: Self = Self(2);
    /// Client side only: do not re-render (4).
    pub const INVISIBLE: Self = Self(4);
    /// Client side only: re-render on the main thread (8).
    pub const IMMEDIATE: Self = Self(8);
    /// Skip the shape updates of the neighbours (16).
    pub const KNOWN_SHAPE: Self = Self(16);
    /// Shape updates that remove a block drop nothing (32).
    pub const SUPPRESS_DROPS: Self = Self(32);
    /// The change is a piston move (64).
    pub const MOVE_BY_PISTON: Self = Self(64);
    /// Redstone wire ignores the shape update (128).
    pub const SKIP_SHAPE_UPDATE_ON_WIRE: Self = Self(128);
    /// No `preRemoveSideEffects` of the removed block entity (256).
    pub const SKIP_BLOCK_ENTITY_SIDE_EFFECTS: Self = Self(256);
    /// No `onPlace` of the new state (512).
    pub const SKIP_ON_PLACE: Self = Self(512);
    /// Paper's temporary flag: no POI update (4096).
    pub const SKIP_POI: Self = Self(4096);

    /// `UPDATE_ALL`: neighbours and clients (3).
    pub const ALL: Self = Self(3);
    /// `UPDATE_ALL_IMMEDIATE` (11), used by block placement.
    pub const ALL_IMMEDIATE: Self = Self(11);
    /// `UPDATE_NONE` (260): invisible, no block entity side effects. Shape updates still run.
    pub const NONE: Self = Self(260);
    /// `UPDATE_SKIP_ALL_SIDEEFFECTS` (816): known shape, no drops, no block entity side
    /// effects, no `onPlace`.
    pub const SKIP_ALL_SIDE_EFFECTS: Self = Self(816);

    /// Whether every flag of `other` is set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// These flags without those of `other`.
    #[must_use]
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

impl BitOr for UpdateFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for UpdateFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// `Block.UPDATE_LIMIT`: the recursion budget of shape updates. Each `set_block` made by a
/// shape update gets one less; at 0 the changed block updates no neighbour shape.
pub const UPDATE_LIMIT: i32 = 512;

/// Paper's default `max-chained-neighbor-updates` (`server.properties`): updates queued in one
/// run past this many are dropped. Negative means no limit.
pub const DEFAULT_MAX_CHAINED_NEIGHBOR_UPDATES: i32 = 1_000_000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composites_match_vanilla() {
        assert_eq!(
            UpdateFlags::NEIGHBORS | UpdateFlags::CLIENTS,
            UpdateFlags::ALL
        );
        assert_eq!(
            UpdateFlags::ALL | UpdateFlags::IMMEDIATE,
            UpdateFlags::ALL_IMMEDIATE
        );
        assert_eq!(
            UpdateFlags::INVISIBLE | UpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS,
            UpdateFlags::NONE
        );
        assert_eq!(
            UpdateFlags::KNOWN_SHAPE
                | UpdateFlags::SUPPRESS_DROPS
                | UpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS
                | UpdateFlags::SKIP_ON_PLACE,
            UpdateFlags::SKIP_ALL_SIDE_EFFECTS
        );
        assert!(UpdateFlags::ALL.contains(UpdateFlags::CLIENTS));
        assert!(!UpdateFlags::NONE.contains(UpdateFlags::KNOWN_SHAPE));
        // `neighbourUpdateFlags = flags & ~(SUPPRESS_DROPS | NEIGHBORS)`.
        assert_eq!(
            UpdateFlags(35).without(UpdateFlags::SUPPRESS_DROPS | UpdateFlags::NEIGHBORS),
            UpdateFlags::CLIENTS
        );
        let mut flags = UpdateFlags::EMPTY;
        flags |= UpdateFlags::MOVE_BY_PISTON;
        assert_eq!(flags.0, 64);
    }
}
