//! `minecraft:waypoint`: the locator bar (clientbound).

use plank_types::Identifier;
use uuid::Uuid;

use crate::ids::play::clientbound as cb;
use crate::types::VarInt;
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// What a [`Waypoint`] packet does with its waypoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaypointOperation {
    /// 0: start tracking.
    Track,
    /// 1: stop tracking.
    Untrack,
    /// 2: update a tracked waypoint.
    Update,
}

impl Encode for WaypointOperation {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(match self {
            Self::Track => 0,
            Self::Untrack => 1,
            Self::Update => 2,
        })
        .encode(out)
    }
}

impl Decode for WaypointOperation {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            0 => Ok(Self::Track),
            1 => Ok(Self::Untrack),
            2 => Ok(Self::Update),
            other => Err(DecodeError::InvalidValue {
                what: "waypoint operation",
                value: other.into(),
            }),
        }
    }
}

/// The identifier of a waypoint: an entity UUID or a name (`Either<UUID, String>`, written as
/// a boolean "is UUID" followed by the value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaypointId {
    /// The UUID of the entity that transmits the waypoint.
    Uuid(Uuid),
    /// A named waypoint.
    Name(String),
}

impl Encode for WaypointId {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::Uuid(uuid) => {
                true.encode(out)?;
                uuid.encode(out)
            }
            Self::Name(name) => {
                false.encode(out)?;
                name.encode(out)
            }
        }
    }
}

impl Decode for WaypointId {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        if bool::decode(input)? {
            Ok(Self::Uuid(Uuid::decode(input)?))
        } else {
            Ok(Self::Name(String::decode(input)?))
        }
    }
}

/// How a waypoint is drawn (`Waypoint.Icon`): a style asset and an optional RGB color.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaypointIcon {
    /// Style asset id (`minecraft:default` unless overridden).
    pub style: Identifier,
    /// `0xRRGGBB` color override (written as three bytes).
    pub color: Option<u32>,
}

impl WaypointIcon {
    /// The default icon: style `minecraft:default`, no color. Vanilla also writes it for
    /// untrack packets.
    pub fn default_style() -> Self {
        Self {
            style: Identifier::minecraft("default")
                .unwrap_or_else(|e| panic!("static identifier minecraft:default: {e}")),
            color: None,
        }
    }
}

impl Encode for WaypointIcon {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.style.encode(out)?;
        match self.color {
            Some(rgb) => {
                true.encode(out)?;
                out.extend_from_slice(&rgb.to_be_bytes()[1..]);
                Ok(())
            }
            None => false.encode(out),
        }
    }
}

impl Decode for WaypointIcon {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let style = Identifier::decode(input)?;
        let color = if bool::decode(input)? {
            let [r, g, b] = [u8::decode(input)?, u8::decode(input)?, u8::decode(input)?];
            Some(u32::from_be_bytes([0, r, g, b]))
        } else {
            None
        };
        Ok(Self { style, color })
    }
}

/// Where a tracked waypoint is (`TrackedWaypoint.Type` and its contents).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WaypointData {
    /// Type 0: no position (untrack).
    Empty,
    /// Type 1: an exact block position (the transmitter is close).
    Vec3i {
        /// X.
        x: i32,
        /// Y.
        y: i32,
        /// Z.
        z: i32,
    },
    /// Type 2: a chunk (the transmitter is farther away).
    Chunk {
        /// Chunk X.
        x: i32,
        /// Chunk Z.
        z: i32,
    },
    /// Type 3: only a direction, as an angle in radians (the transmitter is very far away).
    Azimuth(f32),
}

impl Encode for WaypointData {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match *self {
            Self::Empty => VarInt(0).encode(out),
            Self::Vec3i { x, y, z } => {
                VarInt(1).encode(out)?;
                VarInt(x).encode(out)?;
                VarInt(y).encode(out)?;
                VarInt(z).encode(out)
            }
            Self::Chunk { x, z } => {
                VarInt(2).encode(out)?;
                VarInt(x).encode(out)?;
                VarInt(z).encode(out)
            }
            Self::Azimuth(angle) => {
                VarInt(3).encode(out)?;
                angle.encode(out)
            }
        }
    }
}

impl Decode for WaypointData {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let varint = |input: &mut &[u8]| VarInt::decode(input).map(|v| v.0);
        match varint(input)? {
            0 => Ok(Self::Empty),
            1 => Ok(Self::Vec3i {
                x: varint(input)?,
                y: varint(input)?,
                z: varint(input)?,
            }),
            2 => Ok(Self::Chunk {
                x: varint(input)?,
                z: varint(input)?,
            }),
            3 => Ok(Self::Azimuth(f32::decode(input)?)),
            other => Err(DecodeError::InvalidValue {
                what: "waypoint type",
                value: other.into(),
            }),
        }
    }
}

/// A tracked waypoint (`TrackedWaypoint`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct TrackedWaypoint {
    /// Identifier.
    pub id: WaypointId,
    /// Icon.
    pub icon: WaypointIcon,
    /// Position.
    pub data: WaypointData,
}

/// `minecraft:waypoint` (`ClientboundTrackedWaypointPacket`).
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::WAYPOINT)]
pub struct Waypoint {
    /// Operation.
    pub operation: WaypointOperation,
    /// Waypoint.
    pub waypoint: TrackedWaypoint,
}

impl Waypoint {
    /// Stops tracking the waypoint of `uuid` (default icon, empty position, like vanilla).
    pub fn untrack(uuid: Uuid) -> Self {
        Self {
            operation: WaypointOperation::Untrack,
            waypoint: TrackedWaypoint {
                id: WaypointId::Uuid(uuid),
                icon: WaypointIcon::default_style(),
                data: WaypointData::Empty,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_exact;
    use proptest::prelude::*;

    fn arb_data() -> impl Strategy<Value = WaypointData> {
        prop_oneof![
            Just(WaypointData::Empty),
            (any::<i32>(), any::<i32>(), any::<i32>()).prop_map(|(x, y, z)| WaypointData::Vec3i {
                x,
                y,
                z
            }),
            (any::<i32>(), any::<i32>()).prop_map(|(x, z)| WaypointData::Chunk { x, z }),
            (-4.0f32..4.0).prop_map(WaypointData::Azimuth),
        ]
    }

    proptest! {
        #[test]
        fn waypoint_round_trip(
            op in 0..3usize,
            uuid in proptest::option::of(any::<u128>()),
            name in "[a-z]{0,8}",
            color in proptest::option::of(0..=0x00FF_FFFFu32),
            data in arb_data(),
        ) {
            let packet = Waypoint {
                operation: [WaypointOperation::Track, WaypointOperation::Untrack, WaypointOperation::Update][op],
                waypoint: TrackedWaypoint {
                    id: uuid.map_or(WaypointId::Name(name), |u| WaypointId::Uuid(Uuid::from_u128(u))),
                    icon: WaypointIcon { style: Identifier::minecraft("bowtie").unwrap(), color },
                    data,
                },
            };
            let mut bytes = Vec::new();
            packet.encode(&mut bytes).unwrap();
            prop_assert_eq!(decode_exact::<Waypoint>(&bytes).unwrap(), packet);
        }
    }

    #[test]
    fn azimuth_layout() {
        let packet = Waypoint {
            operation: WaypointOperation::Update,
            waypoint: TrackedWaypoint {
                id: WaypointId::Name("x".into()),
                icon: WaypointIcon {
                    style: Identifier::minecraft("default").unwrap(),
                    color: Some(0x0012_3456),
                },
                data: WaypointData::Azimuth(1.5),
            },
        };
        let mut bytes = Vec::new();
        packet.encode(&mut bytes).unwrap();
        let mut expected = vec![2, 0, 1, b'x', 17];
        expected.extend_from_slice(b"minecraft:default");
        expected.extend_from_slice(&[1, 0x12, 0x34, 0x56, 3]);
        expected.extend_from_slice(&1.5f32.to_be_bytes());
        assert_eq!(bytes, expected);
    }
}
