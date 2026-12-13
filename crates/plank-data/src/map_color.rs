//! The map colour of every block state, from Plank's map colour probe (`MapColors.java`).
//!
//! A map item paints each of its 128x128 pixels with the map colour of the block it finds
//! there, plus a brightness: the packed byte is `colour << 2 | brightness` (`MapColor.getPackedId`).
//! Only the id matters on the server; the client turns it into RGB.

/// One vanilla `MapColor`: its id (0..=63).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MapColor(u8);

/// The brightness of a map pixel (`MapColor.Brightness`), in packed-id order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Brightness {
    /// Id 0.
    Low,
    /// Id 1.
    Normal,
    /// Id 2.
    High,
    /// Id 3.
    Lowest,
}

impl Brightness {
    /// The packed-id bits of this brightness.
    pub const fn id(self) -> u8 {
        match self {
            Self::Low => 0,
            Self::Normal => 1,
            Self::High => 2,
            Self::Lowest => 3,
        }
    }
}

impl MapColor {
    /// `MapColor.NONE` (id 0): a transparent pixel.
    pub const NONE: Self = Self(0);
    /// `MapColor.WATER` (id 12): water, shaded by depth.
    pub const WATER: Self = Self(12);

    /// The colour with id `id`, masked to the six bits a packed id has room for
    /// (`MapColor.byIdUnsafe`: an unknown id reads as `NONE`, which callers check).
    pub const fn from_id(id: u8) -> Self {
        Self(id & 63)
    }

    /// The colour id (0..=63).
    pub const fn id(self) -> u8 {
        self.0
    }

    /// Whether this is `MapColor.NONE`.
    pub const fn is_none(self) -> bool {
        self.0 == 0
    }

    /// `MapColor.getPackedId`: the byte a map item stores for this colour at `brightness`.
    pub const fn packed(self, brightness: Brightness) -> u8 {
        self.0 << 2 | brightness.id() & 3
    }
}

/// The map colour of block state `state`; `NONE` for an id outside the table.
pub fn map_color(state: u16) -> MapColor {
    MAP_COLORS
        .get(usize::from(state))
        .map_or(MapColor::NONE, |id| MapColor::from_id(*id))
}

/// The map colour of `state` before masking: the raw probe value.
pub fn raw_map_color(state: u16) -> Option<u8> {
    MAP_COLORS.get(usize::from(state)).copied()
}

/// Every block state's map colour id, in state id order.
pub fn state_colors() -> &'static [u8] {
    MAP_COLORS
}

#[rustfmt::skip]
#[path = "generated/map_colors.rs"]
mod generated;

use generated::MAP_COLORS;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::STATE_COUNT;

    #[test]
    fn the_table_covers_every_state() {
        assert_eq!(MAP_COLORS.len(), STATE_COUNT as usize);
        for state in 0..u16::try_from(STATE_COUNT).unwrap() {
            assert!(
                raw_map_color(state).is_some_and(|c| c < 64),
                "state {state}"
            );
        }
        assert_eq!(raw_map_color(u16::try_from(STATE_COUNT).unwrap()), None);
    }

    #[test]
    fn spot_colours() {
        let named = |name: &str| {
            let state = crate::blocks::default_state(name).unwrap();
            map_color(state)
        };
        assert_eq!(named("minecraft:water"), MapColor::WATER);
        assert_eq!(named("minecraft:stone"), MapColor::from_id(11));
        assert_eq!(named("minecraft:grass_block"), MapColor::from_id(1));
        assert_eq!(named("minecraft:air"), MapColor::NONE);
    }

    #[test]
    fn packed_ids_keep_the_brightness_bits() {
        assert_eq!(MapColor::WATER.packed(Brightness::Low), 12 << 2);
        assert_eq!(MapColor::WATER.packed(Brightness::Normal), (12 << 2) | 1);
        assert_eq!(MapColor::WATER.packed(Brightness::High), (12 << 2) | 2);
        assert_eq!(MapColor::WATER.packed(Brightness::Lowest), (12 << 2) | 3);
        assert_eq!(MapColor::NONE.packed(Brightness::High), 2);
    }
}
