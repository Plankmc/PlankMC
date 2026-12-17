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

/// The map colour of block state `state` for the running version; `NONE` for an id outside
/// the table.
pub fn map_color(state: u16) -> MapColor {
    raw_map_color(state).map_or(MapColor::NONE, MapColor::from_id)
}

/// The map colour of `state` before masking: the raw probe value of the running version.
pub fn raw_map_color(state: u16) -> Option<u8> {
    match crate::game_data::current() {
        crate::GameVersion::V26_3 => {
            let old = crate::translation::BLOCK_STATES.to_26_3(u32::from(state))?;
            generated_26_3::MAP_COLORS
                .get(usize::try_from(old).ok()?)
                .copied()
        }
        crate::GameVersion::V26_4 => MAP_COLORS.get(usize::from(state)).copied(),
    }
}

/// Every block state's map colour id, in state id order, for the running version (26.3's are
/// in 26.3 state id order).
pub fn state_colors() -> &'static [u8] {
    match crate::game_data::current() {
        crate::GameVersion::V26_3 => generated_26_3::MAP_COLORS,
        crate::GameVersion::V26_4 => MAP_COLORS,
    }
}

#[rustfmt::skip]
#[path = "generated/map_colors.rs"]
mod generated;

#[rustfmt::skip]
#[path = "generated/map_colors_26_3.rs"]
mod generated_26_3;

use generated::MAP_COLORS;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GameVersion;
    use crate::blocks::STATE_COUNT;
    use crate::game_data::with_version;
    use crate::translation::BLOCK_STATES;

    #[test]
    fn the_table_covers_every_state() {
        with_version(GameVersion::V26_4, || {
            assert_eq!(MAP_COLORS.len(), STATE_COUNT as usize);
            for state in 0..u16::try_from(STATE_COUNT).unwrap() {
                assert!(
                    raw_map_color(state).is_some_and(|c| c < 64),
                    "state {state}"
                );
            }
            assert_eq!(raw_map_color(u16::try_from(STATE_COUNT).unwrap()), None);
        });
        with_version(GameVersion::V26_3, || {
            for old in 0..u16::try_from(generated_26_3::MAP_COLORS.len()).unwrap() {
                let canonical = BLOCK_STATES.from_26_3(u32::from(old)).unwrap();
                assert_eq!(
                    raw_map_color(u16::try_from(canonical).unwrap()),
                    Some(generated_26_3::MAP_COLORS[usize::from(old)]),
                    "26.3 state {old}"
                );
            }
        });
    }

    /// Every state both versions have: 26.3 mode gives 26.3's own probe colour, not 26.4's.
    #[test]
    fn every_shared_state_has_its_26_3_colour() {
        let mut shared = 0;
        with_version(GameVersion::V26_3, || {
            for (old, expected) in generated_26_3::MAP_COLORS.iter().enumerate() {
                let Some(canonical) = BLOCK_STATES.from_26_3(u32::try_from(old).unwrap()) else {
                    continue;
                };
                shared += 1;
                let state = u16::try_from(canonical).unwrap();
                assert_eq!(
                    raw_map_color(state),
                    Some(*expected),
                    "26.3 state {old} (canonical {canonical})"
                );
                assert_eq!(map_color(state).id(), *expected, "26.3 state {old}");
            }
        });
        assert!(shared > 35_000, "only {shared} shared states");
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
