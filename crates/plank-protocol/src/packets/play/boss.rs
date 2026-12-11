//! `minecraft:boss_event`: the boss bar (clientbound).
//!
//! One packet per operation (`ClientboundBossEventPacket`): a bar is created on the client
//! with [`BossEventOperation::Add`], changed by the update operations and removed by
//! [`BossEventOperation::Remove`]. The bar is identified by a UUID the owner picks, not by an
//! entity id.

use plank_types::TextComponent;
use uuid::Uuid;

use crate::ids::play::clientbound as cb;
use crate::types::VarInt;
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// `BossEvent.BossBarColor`, in wire order (the enum ordinal is written).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BossBarColor {
    /// Pink (the ender dragon's default).
    #[default]
    Pink,
    /// Blue.
    Blue,
    /// Red.
    Red,
    /// Green.
    Green,
    /// Yellow.
    Yellow,
    /// Purple (the wither).
    Purple,
    /// White (custom bars).
    White,
}

impl BossBarColor {
    /// Every color, in wire order.
    pub const ALL: [Self; 7] = [
        Self::Pink,
        Self::Blue,
        Self::Red,
        Self::Green,
        Self::Yellow,
        Self::Purple,
        Self::White,
    ];

    /// The wire value (the enum ordinal).
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::Pink => 0,
            Self::Blue => 1,
            Self::Red => 2,
            Self::Green => 3,
            Self::Yellow => 4,
            Self::Purple => 5,
            Self::White => 6,
        }
    }

    /// The color of wire value `ordinal`, `None` when it is out of range.
    pub const fn from_ordinal(ordinal: i32) -> Option<Self> {
        match ordinal {
            0 => Some(Self::Pink),
            1 => Some(Self::Blue),
            2 => Some(Self::Red),
            3 => Some(Self::Green),
            4 => Some(Self::Yellow),
            5 => Some(Self::Purple),
            6 => Some(Self::White),
            _ => None,
        }
    }
}

impl Encode for BossBarColor {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.ordinal()).encode(out)
    }
}

impl Decode for BossBarColor {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let raw = VarInt::decode(input)?.0;
        Self::from_ordinal(raw).ok_or(DecodeError::InvalidValue {
            what: "boss bar color",
            value: raw.into(),
        })
    }
}

/// `BossEvent.BossBarOverlay`, in wire order (the enum ordinal is written).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BossBarOverlay {
    /// One continuous bar.
    #[default]
    Progress,
    /// Six notches.
    Notched6,
    /// Ten notches.
    Notched10,
    /// Twelve notches.
    Notched12,
    /// Twenty notches.
    Notched20,
}

impl BossBarOverlay {
    /// Every overlay, in wire order.
    pub const ALL: [Self; 5] = [
        Self::Progress,
        Self::Notched6,
        Self::Notched10,
        Self::Notched12,
        Self::Notched20,
    ];

    /// The wire value (the enum ordinal).
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::Progress => 0,
            Self::Notched6 => 1,
            Self::Notched10 => 2,
            Self::Notched12 => 3,
            Self::Notched20 => 4,
        }
    }

    /// The overlay of wire value `ordinal`, `None` when it is out of range.
    pub const fn from_ordinal(ordinal: i32) -> Option<Self> {
        match ordinal {
            0 => Some(Self::Progress),
            1 => Some(Self::Notched6),
            2 => Some(Self::Notched10),
            3 => Some(Self::Notched12),
            4 => Some(Self::Notched20),
            _ => None,
        }
    }
}

impl Encode for BossBarOverlay {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.ordinal()).encode(out)
    }
}

impl Decode for BossBarOverlay {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let raw = VarInt::decode(input)?.0;
        Self::from_ordinal(raw).ok_or(DecodeError::InvalidValue {
            what: "boss bar overlay",
            value: raw.into(),
        })
    }
}

/// The operation type ids (`ClientboundBossEventPacket.OperationType` ordinals).
pub mod operation_type {
    /// Create the bar (`ADD`).
    pub const ADD: i32 = 0;
    /// Remove the bar (`REMOVE`).
    pub const REMOVE: i32 = 1;
    /// Change the progress (`UPDATE_PROGRESS`).
    pub const UPDATE_PROGRESS: i32 = 2;
    /// Change the name (`UPDATE_NAME`).
    pub const UPDATE_NAME: i32 = 3;
    /// Change the color and overlay (`UPDATE_STYLE`).
    pub const UPDATE_STYLE: i32 = 4;
    /// Change the three flags (`UPDATE_PROPERTIES`).
    pub const UPDATE_PROPERTIES: i32 = 5;
}

/// The bits of the flags byte of the add and update-properties operations
/// (`ClientboundBossEventPacket.encodeProperties`).
pub mod property {
    /// Darken the sky (`FLAG_DARKEN`).
    pub const DARKEN_SCREEN: u8 = 1;
    /// Play the boss music (`FLAG_MUSIC`).
    pub const PLAY_BOSS_MUSIC: u8 = 2;
    /// Draw the fog (`FLAG_FOG`).
    pub const CREATE_WORLD_FOG: u8 = 4;
}

/// One operation of a [`BossEvent`] packet (`ClientboundBossEventPacket.Operation`).
#[derive(Debug, Clone, PartialEq)]
pub enum BossEventOperation {
    /// Create the bar on the client (`AddOperation`): the full current state.
    Add {
        /// The bar's name.
        name: TextComponent,
        /// Progress, 0 to 1.
        progress: f32,
        /// The bar's color.
        color: BossBarColor,
        /// The bar's overlay.
        overlay: BossBarOverlay,
        /// Darken the sky while the bar shows.
        darken_screen: bool,
        /// Play the boss music while the bar shows.
        play_boss_music: bool,
        /// Draw the fog while the bar shows.
        create_world_fog: bool,
    },
    /// Remove the bar (`REMOVE_OPERATION`).
    Remove,
    /// Change the progress (`UpdateProgressOperation`).
    UpdateProgress(f32),
    /// Change the name (`UpdateNameOperation`).
    UpdateName(TextComponent),
    /// Change the color and overlay (`UpdateStyleOperation`).
    UpdateStyle {
        /// The new color.
        color: BossBarColor,
        /// The new overlay.
        overlay: BossBarOverlay,
    },
    /// Change the flags (`UpdatePropertiesOperation`).
    UpdateProperties {
        /// Darken the sky.
        darken_screen: bool,
        /// Play the boss music.
        play_boss_music: bool,
        /// Draw the fog.
        create_world_fog: bool,
    },
}

impl BossEventOperation {
    /// The flags byte of an add or update-properties operation.
    pub const fn flags(darken_screen: bool, play_boss_music: bool, create_world_fog: bool) -> u8 {
        let mut flags = 0;
        if darken_screen {
            flags |= property::DARKEN_SCREEN;
        }
        if play_boss_music {
            flags |= property::PLAY_BOSS_MUSIC;
        }
        if create_world_fog {
            flags |= property::CREATE_WORLD_FOG;
        }
        flags
    }

    /// The operation type id (see [`operation_type`]).
    pub const fn type_id(&self) -> i32 {
        match self {
            Self::Add { .. } => operation_type::ADD,
            Self::Remove => operation_type::REMOVE,
            Self::UpdateProgress(_) => operation_type::UPDATE_PROGRESS,
            Self::UpdateName(_) => operation_type::UPDATE_NAME,
            Self::UpdateStyle { .. } => operation_type::UPDATE_STYLE,
            Self::UpdateProperties { .. } => operation_type::UPDATE_PROPERTIES,
        }
    }
}

impl Encode for BossEventOperation {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.type_id()).encode(out)?;
        match self {
            Self::Add {
                name,
                progress,
                color,
                overlay,
                darken_screen,
                play_boss_music,
                create_world_fog,
            } => {
                name.encode(out)?;
                progress.encode(out)?;
                color.encode(out)?;
                overlay.encode(out)?;
                Self::flags(*darken_screen, *play_boss_music, *create_world_fog).encode(out)
            }
            Self::Remove => Ok(()),
            Self::UpdateProgress(progress) => progress.encode(out),
            Self::UpdateName(name) => name.encode(out),
            Self::UpdateStyle { color, overlay } => {
                color.encode(out)?;
                overlay.encode(out)
            }
            Self::UpdateProperties {
                darken_screen,
                play_boss_music,
                create_world_fog,
            } => Self::flags(*darken_screen, *play_boss_music, *create_world_fog).encode(out),
        }
    }
}

impl Decode for BossEventOperation {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let kind = VarInt::decode(input)?.0;
        Ok(match kind {
            operation_type::ADD => {
                let name = TextComponent::decode(input)?;
                let progress = f32::decode(input)?;
                let color = BossBarColor::decode(input)?;
                let overlay = BossBarOverlay::decode(input)?;
                let flags = u8::decode(input)?;
                Self::Add {
                    name,
                    progress,
                    color,
                    overlay,
                    darken_screen: flags & property::DARKEN_SCREEN != 0,
                    play_boss_music: flags & property::PLAY_BOSS_MUSIC != 0,
                    create_world_fog: flags & property::CREATE_WORLD_FOG != 0,
                }
            }
            operation_type::REMOVE => Self::Remove,
            operation_type::UPDATE_PROGRESS => Self::UpdateProgress(f32::decode(input)?),
            operation_type::UPDATE_NAME => Self::UpdateName(TextComponent::decode(input)?),
            operation_type::UPDATE_STYLE => Self::UpdateStyle {
                color: BossBarColor::decode(input)?,
                overlay: BossBarOverlay::decode(input)?,
            },
            operation_type::UPDATE_PROPERTIES => {
                let flags = u8::decode(input)?;
                Self::UpdateProperties {
                    darken_screen: flags & property::DARKEN_SCREEN != 0,
                    play_boss_music: flags & property::PLAY_BOSS_MUSIC != 0,
                    create_world_fog: flags & property::CREATE_WORLD_FOG != 0,
                }
            }
            other => {
                return Err(DecodeError::InvalidValue {
                    what: "boss event operation",
                    value: other.into(),
                });
            }
        })
    }
}

/// `minecraft:boss_event` (`ClientboundBossEventPacket`).
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::BOSS_EVENT)]
pub struct BossEvent {
    /// The bar's id (a UUID the owner picks; not an entity id).
    pub id: Uuid,
    /// What the packet does.
    pub operation: BossEventOperation,
}

impl BossEvent {
    /// The packet that removes the bar `id`.
    pub const fn remove(id: Uuid) -> Self {
        Self {
            id,
            operation: BossEventOperation::Remove,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_exact, encode_packet};

    fn enc<T: Encode>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.encode(&mut out).unwrap();
        out
    }

    fn sample_add() -> BossEventOperation {
        BossEventOperation::Add {
            name: TextComponent::text("Boss"),
            progress: 0.75,
            color: BossBarColor::Purple,
            overlay: BossBarOverlay::Progress,
            darken_screen: true,
            play_boss_music: false,
            create_world_fog: true,
        }
    }

    #[test]
    fn add_layout_is_the_vanilla_codec() {
        // ADD, then the component as a network NBT string ("Boss"), the float, the two enum
        // ordinals and the flags byte (darken | fog).
        let mut expected = vec![0, 8, 0, 4, b'B', b'o', b's', b's'];
        expected.extend_from_slice(&0.75f32.to_be_bytes());
        expected.extend_from_slice(&[5, 0, 5]);
        assert_eq!(enc(&sample_add()), expected);
    }

    #[test]
    fn every_operation_type_layout() {
        let uuid = Uuid::from_u128(0x2c52_9f98_76bc_3d80_aef8_9634_b44a_ee4b);
        let head = uuid.as_bytes();
        let update = |operation: BossEventOperation, tail: &[u8]| {
            let mut expected = head.to_vec();
            expected.extend_from_slice(tail);
            assert_eq!(
                enc(&BossEvent {
                    id: uuid,
                    operation
                }),
                expected
            );
        };
        update(BossEventOperation::Remove, &[1]);
        update(BossEventOperation::UpdateProgress(0.5), &[2, 0x3f, 0, 0, 0]);
        update(
            BossEventOperation::UpdateName(TextComponent::text("Hi")),
            &[3, 8, 0, 2, b'H', b'i'],
        );
        update(
            BossEventOperation::UpdateStyle {
                color: BossBarColor::Red,
                overlay: BossBarOverlay::Notched20,
            },
            &[4, 2, 4],
        );
        update(
            BossEventOperation::UpdateProperties {
                darken_screen: false,
                play_boss_music: true,
                create_world_fog: true,
            },
            &[5, 6],
        );
        // The packet id comes first in a whole packet.
        let bytes = encode_packet(&BossEvent::remove(uuid)).unwrap();
        assert_eq!(bytes[0], u8::try_from(cb::BOSS_EVENT).unwrap());
        assert_eq!(&bytes[1..], &[head.as_slice(), &[1]].concat());
    }

    #[test]
    fn flags_and_ordinals_cover_every_value() {
        for (index, color) in BossBarColor::ALL.into_iter().enumerate() {
            assert_eq!(color.ordinal(), i32::try_from(index).unwrap());
            assert_eq!(BossBarColor::from_ordinal(color.ordinal()), Some(color));
        }
        assert_eq!(BossBarColor::from_ordinal(7), None);
        for (index, overlay) in BossBarOverlay::ALL.into_iter().enumerate() {
            assert_eq!(overlay.ordinal(), i32::try_from(index).unwrap());
            assert_eq!(
                BossBarOverlay::from_ordinal(overlay.ordinal()),
                Some(overlay)
            );
        }
        assert_eq!(BossBarOverlay::from_ordinal(5), None);
        assert_eq!(BossEventOperation::flags(false, false, false), 0);
        assert_eq!(BossEventOperation::flags(true, false, false), 1);
        assert_eq!(BossEventOperation::flags(false, true, false), 2);
        assert_eq!(BossEventOperation::flags(false, false, true), 4);
        assert_eq!(BossEventOperation::flags(true, true, true), 7);
    }

    #[test]
    fn unknown_operation_and_enum_ids_are_rejected() {
        assert!(decode_exact::<BossEventOperation>(&[6]).is_err());
        assert!(decode_exact::<BossBarColor>(&[7]).is_err());
        assert!(decode_exact::<BossBarOverlay>(&[5]).is_err());
        // A truncated add payload.
        let bytes = enc(&sample_add());
        assert!(decode_exact::<BossEventOperation>(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn every_operation_round_trips() {
        let operations = [
            sample_add(),
            BossEventOperation::Remove,
            BossEventOperation::UpdateProgress(0.25),
            BossEventOperation::UpdateName(TextComponent::text("Dragon")),
            BossEventOperation::UpdateStyle {
                color: BossBarColor::White,
                overlay: BossBarOverlay::Notched10,
            },
            BossEventOperation::UpdateProperties {
                darken_screen: true,
                play_boss_music: true,
                create_world_fog: false,
            },
        ];
        for operation in operations {
            let bytes = enc(&operation);
            assert_eq!(
                decode_exact::<BossEventOperation>(&bytes).unwrap(),
                operation
            );
        }
    }
}
