//! The boss bar packet of the play state: `minecraft:boss_event`.

use plank_types::TextComponent;
use uuid::Uuid;

use crate::ids::play::clientbound as cb;
use crate::types::VarInt;
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// A boss bar's colour (`BossEvent.BossBarColor`, a `VarInt` ordinal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BossBarColor {
    /// Ordinal 0.
    Pink,
    /// Ordinal 1.
    Blue,
    /// Ordinal 2.
    Red,
    /// Ordinal 3.
    Green,
    /// Ordinal 4.
    Yellow,
    /// Ordinal 5.
    Purple,
    /// Ordinal 6.
    White,
}

impl BossBarColor {
    /// The wire ordinal.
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

    /// The colour of a wire ordinal.
    pub const fn from_ordinal(ordinal: i32) -> Option<Self> {
        Some(match ordinal {
            0 => Self::Pink,
            1 => Self::Blue,
            2 => Self::Red,
            3 => Self::Green,
            4 => Self::Yellow,
            5 => Self::Purple,
            6 => Self::White,
            _ => return None,
        })
    }
}

/// A boss bar's overlay (`BossEvent.BossBarOverlay`, a `VarInt` ordinal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BossBarOverlay {
    /// Ordinal 0.
    Progress,
    /// Ordinal 1.
    Notched6,
    /// Ordinal 2.
    Notched10,
    /// Ordinal 3.
    Notched12,
    /// Ordinal 4.
    Notched20,
}

impl BossBarOverlay {
    /// The wire ordinal.
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::Progress => 0,
            Self::Notched6 => 1,
            Self::Notched10 => 2,
            Self::Notched12 => 3,
            Self::Notched20 => 4,
        }
    }

    /// The overlay of a wire ordinal.
    pub const fn from_ordinal(ordinal: i32) -> Option<Self> {
        Some(match ordinal {
            0 => Self::Progress,
            1 => Self::Notched6,
            2 => Self::Notched10,
            3 => Self::Notched12,
            4 => Self::Notched20,
            _ => return None,
        })
    }
}

/// The `flags` bits of a boss bar: darken the sky, play boss music, create fog.
pub mod boss_flags {
    /// `shouldDarkenScreen`.
    pub const DARKEN: u8 = 1;
    /// `shouldPlayBossMusic`.
    pub const MUSIC: u8 = 2;
    /// `shouldCreateWorldFog`.
    pub const FOG: u8 = 4;
}

/// What a boss event packet does to the bar (`ClientboundBossEventPacket.Operation`).
#[derive(Debug, Clone, PartialEq)]
pub enum BossEventOperation {
    /// Operation 0: the bar appears.
    Add {
        /// The bar's name.
        name: TextComponent,
        /// The progress, 0 to 1.
        progress: f32,
        /// The colour.
        color: BossBarColor,
        /// The overlay.
        overlay: BossBarOverlay,
        /// The [`boss_flags`] bits.
        flags: u8,
    },
    /// Operation 1: the bar goes away.
    Remove,
    /// Operation 2: a new progress.
    UpdateProgress(f32),
    /// Operation 3: a new name.
    UpdateName(TextComponent),
    /// Operation 4: a new style.
    UpdateStyle {
        /// The colour.
        color: BossBarColor,
        /// The overlay.
        overlay: BossBarOverlay,
    },
    /// Operation 5: new flags.
    UpdateProperties(u8),
}

fn invalid(what: &'static str, value: i32) -> DecodeError {
    DecodeError::InvalidValue {
        what,
        value: value.into(),
    }
}

fn decode_color(input: &mut &[u8]) -> Result<BossBarColor, DecodeError> {
    let ordinal = VarInt::decode(input)?.0;
    BossBarColor::from_ordinal(ordinal).ok_or_else(|| invalid("boss bar color", ordinal))
}

fn decode_overlay(input: &mut &[u8]) -> Result<BossBarOverlay, DecodeError> {
    let ordinal = VarInt::decode(input)?.0;
    BossBarOverlay::from_ordinal(ordinal).ok_or_else(|| invalid("boss bar overlay", ordinal))
}

impl Encode for BossEventOperation {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::Add {
                name,
                progress,
                color,
                overlay,
                flags,
            } => {
                VarInt(0).encode(out)?;
                name.encode(out)?;
                progress.encode(out)?;
                VarInt(color.ordinal()).encode(out)?;
                VarInt(overlay.ordinal()).encode(out)?;
                flags.encode(out)
            }
            Self::Remove => VarInt(1).encode(out),
            Self::UpdateProgress(progress) => {
                VarInt(2).encode(out)?;
                progress.encode(out)
            }
            Self::UpdateName(name) => {
                VarInt(3).encode(out)?;
                name.encode(out)
            }
            Self::UpdateStyle { color, overlay } => {
                VarInt(4).encode(out)?;
                VarInt(color.ordinal()).encode(out)?;
                VarInt(overlay.ordinal()).encode(out)
            }
            Self::UpdateProperties(flags) => {
                VarInt(5).encode(out)?;
                flags.encode(out)
            }
        }
    }
}

impl Decode for BossEventOperation {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            0 => Ok(Self::Add {
                name: TextComponent::decode(input)?,
                progress: f32::decode(input)?,
                color: decode_color(input)?,
                overlay: decode_overlay(input)?,
                flags: u8::decode(input)?,
            }),
            1 => Ok(Self::Remove),
            2 => Ok(Self::UpdateProgress(f32::decode(input)?)),
            3 => Ok(Self::UpdateName(TextComponent::decode(input)?)),
            4 => Ok(Self::UpdateStyle {
                color: decode_color(input)?,
                overlay: decode_overlay(input)?,
            }),
            5 => Ok(Self::UpdateProperties(u8::decode(input)?)),
            other => Err(invalid("boss event operation", other)),
        }
    }
}

/// `minecraft:boss_event`: adds, removes or updates one boss bar of the client.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::BOSS_EVENT)]
pub struct BossEvent {
    /// The bar's UUID.
    pub id: Uuid,
    /// What happens to it.
    pub operation: BossEventOperation,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_exact, encode_packet};

    #[test]
    fn operations_round_trip_with_their_ordinals() {
        let id = Uuid::from_u128(7);
        let operations = [
            BossEventOperation::Add {
                name: "raid".into(),
                progress: 0.5,
                color: BossBarColor::Red,
                overlay: BossBarOverlay::Notched10,
                flags: 0,
            },
            BossEventOperation::Remove,
            BossEventOperation::UpdateProgress(0.25),
            BossEventOperation::UpdateName("victory".into()),
            BossEventOperation::UpdateStyle {
                color: BossBarColor::White,
                overlay: BossBarOverlay::Progress,
            },
            BossEventOperation::UpdateProperties(boss_flags::DARKEN | boss_flags::FOG),
        ];
        for (ordinal, operation) in operations.into_iter().enumerate() {
            let packet = BossEvent { id, operation };
            let bytes = encode_packet(&packet).unwrap();
            // The packet id, the UUID, then the operation's ordinal.
            assert_eq!(bytes[0], 9);
            assert_eq!(&bytes[1..17], id.as_bytes());
            assert_eq!(i32::try_from(ordinal).unwrap(), i32::from(bytes[17]));
            assert_eq!(decode_exact::<BossEvent>(&bytes[1..]).unwrap(), packet);
        }
    }

    #[test]
    fn an_unknown_operation_or_colour_is_refused() {
        let id = Uuid::from_u128(1);
        let mut bytes = id.as_bytes().to_vec();
        bytes.push(6);
        assert!(decode_exact::<BossEvent>(&bytes).is_err());
        let mut bytes = id.as_bytes().to_vec();
        bytes.extend_from_slice(&[4, 9, 0]);
        assert!(decode_exact::<BossEvent>(&bytes).is_err());
    }
}
