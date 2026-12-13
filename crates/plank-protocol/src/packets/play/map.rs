//! `minecraft:map_item_data` (`ClientboundMapItemDataPacket`), clientbound.
//!
//! A map update: the map id, its scale and lock, optionally the whole decoration list
//! (replacing the client's) and optionally a rectangle of colour bytes.

use plank_nbt::Tag;

use crate::ids::play::clientbound as cb;
use crate::types::{Nbt, VarInt};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// One decoration of a [`MapItemData`] (`MapDecoration`).
#[derive(Debug, Clone, PartialEq)]
pub struct MapDecoration {
    /// The `minecraft:map_decoration_type` registry id.
    pub kind: i32,
    /// X on the map.
    pub x: i8,
    /// Y on the map.
    pub y: i8,
    /// Rotation (0..=15).
    pub rot: i8,
    /// The optional display name, as a text component's NBT.
    pub name: Option<Tag>,
}

impl Encode for MapDecoration {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.kind).encode(out)?;
        self.x.encode(out)?;
        self.y.encode(out)?;
        self.rot.encode(out)?;
        match &self.name {
            Some(tag) => {
                true.encode(out)?;
                Nbt(Some(tag.clone())).encode(out)?;
            }
            None => false.encode(out)?,
        }
        Ok(())
    }
}

impl Decode for MapDecoration {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let kind = VarInt::decode(input)?.0;
        let x = i8::decode(input)?;
        let y = i8::decode(input)?;
        let rot = i8::decode(input)?;
        let name = if bool::decode(input)? {
            Nbt::decode(input)?.0
        } else {
            None
        };
        Ok(Self {
            kind,
            x,
            y,
            rot,
            name,
        })
    }
}

/// A rectangle of map colours (`MapItemSavedData.MapPatch`). A width of 0 means "no patch".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapPatch {
    /// Left column.
    pub start_x: u8,
    /// Top row.
    pub start_y: u8,
    /// Columns.
    pub width: u8,
    /// Rows.
    pub height: u8,
    /// `width * height` colour bytes, row-major.
    pub colors: Vec<u8>,
}

impl Encode for MapPatch {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.width.encode(out)?;
        if self.width > 0 {
            self.height.encode(out)?;
            self.start_x.encode(out)?;
            self.start_y.encode(out)?;
            self.colors.encode(out)?;
        }
        Ok(())
    }
}

impl Decode for MapPatch {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let width = u8::decode(input)?;
        if width == 0 {
            return Ok(Self {
                start_x: 0,
                start_y: 0,
                width: 0,
                height: 0,
                colors: Vec::new(),
            });
        }
        let height = u8::decode(input)?;
        let start_x = u8::decode(input)?;
        let start_y = u8::decode(input)?;
        let colors = Vec::<u8>::decode(input)?;
        Ok(Self {
            start_x,
            start_y,
            width,
            height,
            colors,
        })
    }
}

/// `minecraft:map_item_data` (`ClientboundMapItemDataPacket`).
#[derive(Debug, Clone, PartialEq)]
pub struct MapItemData {
    /// The map id.
    pub map_id: i32,
    /// The map's scale.
    pub scale: i8,
    /// Whether the map is locked.
    pub locked: bool,
    /// The decorations, when the client should replace its list.
    pub decorations: Option<Vec<MapDecoration>>,
    /// The colour patch, when some colours changed.
    pub patch: Option<MapPatch>,
}

impl Packet for MapItemData {
    const ID: i32 = cb::MAP_ITEM_DATA;
    const NAME: &'static str = "MapItemData";
}

impl Encode for MapItemData {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.map_id).encode(out)?;
        self.scale.encode(out)?;
        self.locked.encode(out)?;
        self.decorations.encode(out)?;
        match &self.patch {
            Some(patch) => patch.encode(out),
            None => 0u8.encode(out),
        }
    }
}

impl Decode for MapItemData {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let map_id = VarInt::decode(input)?.0;
        let scale = i8::decode(input)?;
        let locked = bool::decode(input)?;
        let decorations = Option::<Vec<MapDecoration>>::decode(input)?;
        let patch = MapPatch::decode(input)?;
        Ok(Self {
            map_id,
            scale,
            locked,
            decorations,
            patch: (patch.width > 0).then_some(patch),
        })
    }
}
