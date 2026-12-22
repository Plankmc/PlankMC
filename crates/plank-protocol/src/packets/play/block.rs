//! Block interaction packets of the play state: digging, using items on blocks, signs, block
//! changes, block entities, block events, level events and sounds.

use plank_types::{BlockPos, ChunkPos, Identifier, SectionPos};

use crate::codec::read_length;
use crate::ids::play::{clientbound as cb, serverbound as sb};
use crate::types::{BlockHitResult, BoundedString, ByteArray, Nbt, VarInt, VarLong, direction};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

// =============================================================================================
// Shared enums
// =============================================================================================

/// `InteractionHand` (a `VarInt` id; unknown ids decode as the main hand, like vanilla).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum InteractionHand {
    /// Id 0.
    #[default]
    MainHand,
    /// Id 1.
    OffHand,
}

impl InteractionHand {
    /// The wire id.
    pub const fn id(self) -> i32 {
        match self {
            Self::MainHand => 0,
            Self::OffHand => 1,
        }
    }

    /// The hand of a wire id (`OutOfBoundsStrategy.ZERO`).
    pub const fn from_id(id: i32) -> Self {
        if id == 1 {
            Self::OffHand
        } else {
            Self::MainHand
        }
    }
}

impl Encode for InteractionHand {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.id()).encode(out)
    }
}

impl Decode for InteractionHand {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Ok(Self::from_id(VarInt::decode(input)?.0))
    }
}

/// `SignTextSlot`: which side of a sign (a `VarInt` id; unknown ids decode as the back, like
/// vanilla).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SignSide {
    /// Id 0.
    #[default]
    Back,
    /// Id 1.
    Front,
}

impl SignSide {
    /// The wire id.
    pub const fn id(self) -> i32 {
        match self {
            Self::Back => 0,
            Self::Front => 1,
        }
    }
}

impl Encode for SignSide {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.id()).encode(out)
    }
}

impl Decode for SignSide {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Ok(if VarInt::decode(input)?.0 == 1 {
            Self::Front
        } else {
            Self::Back
        })
    }
}

// =============================================================================================
// Serverbound
// =============================================================================================

/// `ServerboundPlayerActionPacket.Action`, written with `writeEnum` (a `VarInt` ordinal; an
/// ordinal out of range is a decode error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlayerActionKind {
    /// 0: start digging (or break instantly).
    StartDestroyBlock,
    /// 1: the face being dug changed.
    ChangeDestroyDirection,
    /// 2: stop digging without breaking.
    AbortDestroyBlock,
    /// 3: digging finished on the client.
    StopDestroyBlock,
    /// 4: drop the whole selected stack.
    DropAllItems,
    /// 5: drop one item of the selected stack.
    DropItem,
    /// 6: release the used item (bows, shields, ...).
    ReleaseUseItem,
    /// 26.4 only (ordinal 7 there): stop using the item without releasing it.
    CancelUseItem,
    /// 7 in 26.3, 8 in 26.4: swap the main hand and off hand stacks.
    SwapItemWithOffhand,
    /// 8 in 26.3, 9 in 26.4: spear stab.
    Stab,
}

impl PlayerActionKind {
    const ALL: [Self; 9] = [
        Self::StartDestroyBlock,
        Self::ChangeDestroyDirection,
        Self::AbortDestroyBlock,
        Self::StopDestroyBlock,
        Self::DropAllItems,
        Self::DropItem,
        Self::ReleaseUseItem,
        Self::SwapItemWithOffhand,
        Self::Stab,
    ];

    /// The 26.3 ordinal (the list before 26.4 inserted [`Self::CancelUseItem`]).
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)] // at most 8
    pub fn ordinal(self) -> i32 {
        i32::try_from(Self::ALL.iter().position(|&kind| kind == self).unwrap_or(0)).unwrap_or(0)
    }

    /// The wire ordinal of `version`, `None` for an action that version does not have
    /// ([`Self::CancelUseItem`] in 26.3).
    pub fn wire_ordinal(self, version: plank_data::GameVersion) -> Option<i32> {
        if version.at_least(plank_data::GameVersion::V26_4) {
            Some(match self {
                Self::CancelUseItem => 7,
                Self::SwapItemWithOffhand => 8,
                Self::Stab => 9,
                other => other.ordinal(),
            })
        } else if self == Self::CancelUseItem {
            None
        } else {
            Some(self.ordinal())
        }
    }

    /// The action of `ordinal` on `version`'s wire.
    pub fn from_wire(ordinal: i32, version: plank_data::GameVersion) -> Option<Self> {
        if version.at_least(plank_data::GameVersion::V26_4) {
            Some(match ordinal {
                7 => Self::CancelUseItem,
                8 => Self::SwapItemWithOffhand,
                9 => Self::Stab,
                other => *Self::ALL.get(usize::try_from(other).ok()?)?,
            })
        } else {
            Self::ALL.get(usize::try_from(ordinal).ok()?).copied()
        }
    }

    /// Whether the action is one of the four digging actions (the only ones whose sequence
    /// number matters).
    pub const fn is_digging(self) -> bool {
        matches!(
            self,
            Self::StartDestroyBlock
                | Self::ChangeDestroyDirection
                | Self::AbortDestroyBlock
                | Self::StopDestroyBlock
        )
    }
}

/// The version whose action ordinals are written: the session's during translation, the
/// canonical one otherwise.
fn action_encode_version() -> plank_data::GameVersion {
    crate::types::packet_encode_version().unwrap_or_else(plank_data::translation::canonical_version)
}

/// The version whose action ordinals are read.
fn action_decode_version() -> plank_data::GameVersion {
    crate::types::stack_decode_version().unwrap_or_else(plank_data::translation::canonical_version)
}

impl Encode for PlayerActionKind {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        let ordinal =
            self.wire_ordinal(action_encode_version())
                .ok_or(EncodeError::InvalidValue(
                    "player action not in this version",
                ))?;
        VarInt(ordinal).encode(out)
    }
}

impl Decode for PlayerActionKind {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let ordinal = VarInt::decode(input)?.0;
        Self::from_wire(ordinal, action_decode_version()).ok_or(DecodeError::InvalidValue {
            what: "player action",
            value: ordinal.into(),
        })
    }
}

/// `minecraft:player_action`: digging, dropping, releasing the used item and the off-hand swap.
/// The face is an unsigned byte mapped like `Direction.from3DDataValue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Packet)]
#[packet(id = sb::PLAYER_ACTION)]
pub struct PlayerAction {
    /// The action.
    pub action: PlayerActionKind,
    /// The block (meaningful for digging).
    pub pos: BlockPos,
    /// The face (see [`direction`]).
    pub face: u8,
    /// Prediction sequence number to acknowledge.
    pub sequence: VarInt,
}

impl Encode for PlayerAction {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.face > direction::EAST {
            return Err(EncodeError::InvalidValue("block face above 5"));
        }
        self.action.encode(out)?;
        self.pos.encode(out)?;
        self.face.encode(out)?;
        self.sequence.encode(out)
    }
}

impl Decode for PlayerAction {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Ok(Self {
            action: PlayerActionKind::decode(input)?,
            pos: BlockPos::decode(input)?,
            face: direction::from_3d_data_value(u8::decode(input)?.into()),
            sequence: VarInt::decode(input)?,
        })
    }
}

/// `minecraft:use_item_on`: the player used the item in `hand` on a block.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = sb::USE_ITEM_ON)]
pub struct UseItemOn {
    /// The hand.
    pub hand: InteractionHand,
    /// What was hit.
    pub hit: BlockHitResult,
    /// Prediction sequence number to acknowledge.
    pub sequence: VarInt,
}

/// `minecraft:use_item`: the player used the item in `hand` without targeting a block.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = sb::USE_ITEM)]
pub struct UseItem {
    /// The hand.
    pub hand: InteractionHand,
    /// Prediction sequence number to acknowledge.
    pub sequence: VarInt,
    /// The client's yaw (`yRot`); the server snaps the player to it before using the item.
    pub yaw: f32,
    /// The client's pitch (`xRot`).
    pub pitch: f32,
}

/// Maximum length of a sign line in `sign_update`, in UTF-16 units.
pub const MAX_SIGN_LINE: usize = 384;

/// `minecraft:sign_update`: the text of one side of a sign, four lines of at most
/// [`MAX_SIGN_LINE`] units, then the side.
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = sb::SIGN_UPDATE)]
pub struct SignUpdate {
    /// The sign.
    pub pos: BlockPos,
    /// The four lines, raw (formatting codes are stripped by the server).
    pub lines: [String; 4],
    /// The edited side.
    pub side: SignSide,
}

impl Encode for SignUpdate {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.pos.encode(out)?;
        for line in &self.lines {
            crate::types::write_string(line, MAX_SIGN_LINE, out)?;
        }
        self.side.encode(out)
    }
}

impl Decode for SignUpdate {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let pos = BlockPos::decode(input)?;
        let mut lines: [String; 4] = Default::default();
        for line in &mut lines {
            *line = BoundedString::<MAX_SIGN_LINE>::decode(input)?.0;
        }
        Ok(Self {
            pos,
            lines,
            side: SignSide::decode(input)?,
        })
    }
}
/// The mode of a command block in `set_command_block` (`CommandBlockEntity.Mode`, a
/// `VarInt` ordinal: SEQUENCE 0, AUTO 1, REDSTONE 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandBlockMode {
    /// 0: the chain command block.
    Sequence,
    /// 1: the repeating command block.
    Auto,
    /// 2: the impulse command block.
    Redstone,
}

impl CommandBlockMode {
    const ALL: [Self; 3] = [Self::Sequence, Self::Auto, Self::Redstone];

    /// The ordinal.
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::Sequence => 0,
            Self::Auto => 1,
            Self::Redstone => 2,
        }
    }
}

impl Encode for CommandBlockMode {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.ordinal()).encode(out)
    }
}

impl Decode for CommandBlockMode {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let ordinal = VarInt::decode(input)?.0;
        usize::try_from(ordinal)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .ok_or(DecodeError::InvalidValue {
                what: "command block mode",
                value: ordinal.into(),
            })
    }
}

/// The longest command of `set_command_block` and `set_command_minecart` in UTF-16 units
/// (`FriendlyByteBuf.readUtf`'s default bound).
pub const MAX_COMMAND_BLOCK_COMMAND: usize = 32767;

/// `minecraft:set_command_block`: the command block editor's save: the block, its command,
/// the new mode, then one flags byte (track output 1, conditional 2, automatic 4).
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = sb::SET_COMMAND_BLOCK)]
pub struct SetCommandBlock {
    /// The block.
    pub pos: BlockPos,
    /// The command typed in the editor.
    pub command: BoundedString<MAX_COMMAND_BLOCK_COMMAND>,
    /// The mode picked in the editor.
    pub mode: CommandBlockMode,
    /// Whether the output is tracked.
    pub track_output: bool,
    /// Whether the block is conditional.
    pub conditional: bool,
    /// Whether the block is automatic.
    pub automatic: bool,
}

impl Encode for SetCommandBlock {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.pos.encode(out)?;
        self.command.encode(out)?;
        self.mode.encode(out)?;
        let mut flags = 0u8;
        if self.track_output {
            flags |= 1;
        }
        if self.conditional {
            flags |= 2;
        }
        if self.automatic {
            flags |= 4;
        }
        out.push(flags);
        Ok(())
    }
}

impl Decode for SetCommandBlock {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let pos = BlockPos::decode(input)?;
        let command = BoundedString::decode(input)?;
        let mode = CommandBlockMode::decode(input)?;
        let flags = u8::decode(input)?;
        Ok(Self {
            pos,
            command,
            mode,
            track_output: flags & 1 != 0,
            conditional: flags & 2 != 0,
            automatic: flags & 4 != 0,
        })
    }
}

/// `minecraft:set_command_minecart`: the command block minecart editor's save: the cart's
/// entity id, its command, and whether the output is tracked.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::SET_COMMAND_MINECART)]
pub struct SetCommandMinecart {
    /// The cart's entity id.
    pub entity: VarInt,
    /// The command typed in the editor.
    pub command: BoundedString<MAX_COMMAND_BLOCK_COMMAND>,
    /// Whether the output is tracked.
    pub track_output: bool,
}

/// `StructureBlockEntity.UpdateType`, written with `writeEnum` (a `VarInt` ordinal; an
/// ordinal out of range is a decode error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StructureUpdateType {
    /// 0: only the fields change.
    #[default]
    UpdateData,
    /// 1: save the area.
    SaveArea,
    /// 2: load the area.
    LoadArea,
    /// 3: detect the area's size from corner blocks.
    ScanArea,
}

impl StructureUpdateType {
    const ALL: [Self; 4] = [
        Self::UpdateData,
        Self::SaveArea,
        Self::LoadArea,
        Self::ScanArea,
    ];

    /// The wire ordinal.
    pub fn ordinal(self) -> i32 {
        i32::try_from(Self::ALL.iter().position(|&kind| kind == self).unwrap_or(0)).unwrap_or(0)
    }

    fn from_ordinal(ordinal: i32) -> Option<Self> {
        Self::ALL.get(usize::try_from(ordinal).ok()?).copied()
    }
}

impl Encode for StructureUpdateType {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.ordinal()).encode(out)
    }
}

impl Decode for StructureUpdateType {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let ordinal = VarInt::decode(input)?.0;
        Self::from_ordinal(ordinal).ok_or(DecodeError::InvalidValue {
            what: "structure block update type",
            value: ordinal.into(),
        })
    }
}

/// `StructureMode`, by its packet ordinal (the declaration order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StructureModeKind {
    /// 0: `save`.
    Save,
    /// 1: `load`.
    #[default]
    Load,
    /// 2: `corner`.
    Corner,
    /// 3: `data`.
    Data,
}

impl StructureModeKind {
    const ALL: [Self; 4] = [Self::Save, Self::Load, Self::Corner, Self::Data];

    /// The wire ordinal.
    pub fn ordinal(self) -> i32 {
        i32::try_from(Self::ALL.iter().position(|&kind| kind == self).unwrap_or(0)).unwrap_or(0)
    }

    fn from_ordinal(ordinal: i32) -> Option<Self> {
        Self::ALL.get(usize::try_from(ordinal).ok()?).copied()
    }
}

impl Encode for StructureModeKind {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.ordinal()).encode(out)
    }
}

impl Decode for StructureModeKind {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let ordinal = VarInt::decode(input)?.0;
        Self::from_ordinal(ordinal).ok_or(DecodeError::InvalidValue {
            what: "structure mode",
            value: ordinal.into(),
        })
    }
}

/// `Mirror`, by its packet ordinal (the declaration order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StructureMirror {
    /// 0: `none`.
    #[default]
    None,
    /// 1: `left_right`.
    LeftRight,
    /// 2: `front_back`.
    FrontBack,
}

impl StructureMirror {
    const ALL: [Self; 3] = [Self::None, Self::LeftRight, Self::FrontBack];

    /// The wire ordinal.
    pub fn ordinal(self) -> i32 {
        i32::try_from(Self::ALL.iter().position(|&kind| kind == self).unwrap_or(0)).unwrap_or(0)
    }

    fn from_ordinal(ordinal: i32) -> Option<Self> {
        Self::ALL.get(usize::try_from(ordinal).ok()?).copied()
    }
}

impl Encode for StructureMirror {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.ordinal()).encode(out)
    }
}

impl Decode for StructureMirror {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let ordinal = VarInt::decode(input)?.0;
        Self::from_ordinal(ordinal).ok_or(DecodeError::InvalidValue {
            what: "structure mirror",
            value: ordinal.into(),
        })
    }
}

/// `Rotation`, by its stream id (`ByteBufCodecs.idMapper` with the wrapping
/// `ByIdMap.OutOfBoundsStrategy.WRAP`: an id out of range wraps modulo 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StructureRotation {
    /// Id 0: `none`.
    #[default]
    None,
    /// Id 1: `clockwise_90`.
    Clockwise90,
    /// Id 2: `180` (clockwise 180).
    Clockwise180,
    /// Id 3: `counterclockwise_90`.
    Counterclockwise90,
}

impl StructureRotation {
    const ALL: [Self; 4] = [
        Self::None,
        Self::Clockwise90,
        Self::Clockwise180,
        Self::Counterclockwise90,
    ];

    /// The wire id.
    pub fn ordinal(self) -> i32 {
        i32::try_from(Self::ALL.iter().position(|&kind| kind == self).unwrap_or(0)).unwrap_or(0)
    }

    fn from_id(id: i32) -> Self {
        Self::ALL[id.rem_euclid(4) as usize]
    }
}

impl Encode for StructureRotation {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.ordinal()).encode(out)
    }
}

impl Decode for StructureRotation {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Ok(Self::from_id(VarInt::decode(input)?.0))
    }
}

/// The largest per-axis offset a structure block area may start at (the packet clamps the
/// offset bytes to this range).
pub const MAX_STRUCTURE_OFFSET: i32 = 48;

/// The largest per-axis size of a structure block area (the packet clamps the size bytes
/// to `0..=MAX_STRUCTURE_SIZE`).
pub const MAX_STRUCTURE_SIZE: i32 = 48;

/// `minecraft:set_structure_block`: the structure screen's fields for the block at `pos`,
/// and the update to perform. The offset and size travel as bytes and are clamped on
/// decode (-48..=48 and 0..=48 per axis), as is the integrity (0..=1); the four switches
/// travel as one flags byte (ignore entities 1, show air 2, show bounding box 4, strict 8).
#[derive(Debug, Clone, PartialEq, Packet)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the packet carries four independent switches in one flags byte"
)]
#[packet(id = sb::SET_STRUCTURE_BLOCK)]
pub struct SetStructureBlock {
    /// The block.
    pub pos: BlockPos,
    /// What to do after applying the fields.
    pub update_type: StructureUpdateType,
    /// The mode to set.
    pub mode: StructureModeKind,
    /// The structure name.
    pub name: String,
    /// The area offset from the block.
    pub offset: (i32, i32, i32),
    /// The area size.
    pub size: (i32, i32, i32),
    /// The mirror.
    pub mirror: StructureMirror,
    /// The rotation.
    pub rotation: StructureRotation,
    /// The metadata ("custom data tag name").
    pub data: String,
    /// The integrity (0..=1 after decode).
    pub integrity: f32,
    /// The seed.
    pub seed: i64,
    /// Whether entities are ignored when loading.
    pub ignore_entities: bool,
    /// Whether invisible blocks are shown in save mode.
    pub show_air: bool,
    /// Whether the bounding box is shown.
    pub show_bounding_box: bool,
    /// Whether placement is strict (the shape is known).
    pub strict: bool,
}

fn clamp_axis(value: i32, min: i32, max: i32) -> i32 {
    value.clamp(min, max)
}

fn write_axis_byte(value: i32, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    u8::try_from(value.rem_euclid(256)).unwrap_or(0).encode(out)
}

#[allow(
    clippy::cast_possible_wrap,
    reason = "the wire byte is a signed axis value"
)]
fn read_axis_byte(input: &mut &[u8], min: i32, max: i32) -> Result<i32, DecodeError> {
    let byte = u8::decode(input)?;
    #[allow(clippy::cast_sign_loss)]
    let signed = i32::from(byte as i8);
    Ok(clamp_axis(signed, min, max))
}

impl Encode for SetStructureBlock {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.pos.encode(out)?;
        self.update_type.encode(out)?;
        self.mode.encode(out)?;
        crate::types::write_string(&self.name, 32767, out)?;
        for value in [self.offset.0, self.offset.1, self.offset.2] {
            write_axis_byte(value, out)?;
        }
        for value in [self.size.0, self.size.1, self.size.2] {
            write_axis_byte(value, out)?;
        }
        self.mirror.encode(out)?;
        self.rotation.encode(out)?;
        crate::types::write_string(&self.data, 128, out)?;
        self.integrity.encode(out)?;
        VarLong(self.seed).encode(out)?;
        let mut flags = 0u8;
        if self.ignore_entities {
            flags |= 1;
        }
        if self.show_air {
            flags |= 2;
        }
        if self.show_bounding_box {
            flags |= 4;
        }
        if self.strict {
            flags |= 8;
        }
        flags.encode(out)
    }
}

impl Decode for SetStructureBlock {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let pos = BlockPos::decode(input)?;
        let update_type = StructureUpdateType::decode(input)?;
        let mode = StructureModeKind::decode(input)?;
        let name = BoundedString::<32767>::decode(input)?.0;
        let offset = (
            read_axis_byte(input, -MAX_STRUCTURE_OFFSET, MAX_STRUCTURE_OFFSET)?,
            read_axis_byte(input, -MAX_STRUCTURE_OFFSET, MAX_STRUCTURE_OFFSET)?,
            read_axis_byte(input, -MAX_STRUCTURE_OFFSET, MAX_STRUCTURE_OFFSET)?,
        );
        let size = (
            read_axis_byte(input, 0, MAX_STRUCTURE_SIZE)?,
            read_axis_byte(input, 0, MAX_STRUCTURE_SIZE)?,
            read_axis_byte(input, 0, MAX_STRUCTURE_SIZE)?,
        );
        let mirror = StructureMirror::decode(input)?;
        let rotation = StructureRotation::decode(input)?;
        let data = BoundedString::<128>::decode(input)?.0;
        let integrity = f32::decode(input)?.clamp(0.0, 1.0);
        let seed = VarLong::decode(input)?.0;
        let flags = u8::decode(input)?;
        Ok(Self {
            pos,
            update_type,
            mode,
            name,
            offset,
            size,
            mirror,
            rotation,
            data,
            integrity,
            seed,
            ignore_entities: flags & 1 != 0,
            show_air: flags & 2 != 0,
            show_bounding_box: flags & 4 != 0,
            strict: flags & 8 != 0,
        })
    }
}

/// `JigsawBlockEntity.JointType`, by its serialized name (the packet carries the name
/// and reads an unknown one as `aligned`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum JigsawJoint {
    /// `rollable`.
    #[default]
    Rollable,
    /// `aligned`.
    Aligned,
}

impl JigsawJoint {
    /// The serialized name.
    pub const fn serialized_name(self) -> &'static str {
        match self {
            Self::Rollable => "rollable",
            Self::Aligned => "aligned",
        }
    }

    /// The serialized name decoded; anything else is `aligned`.
    pub fn from_serialized(name: &str) -> Self {
        match name {
            "rollable" => Self::Rollable,
            _ => Self::Aligned,
        }
    }
}

impl Encode for JigsawJoint {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        crate::types::write_string(self.serialized_name(), 32767, out)
    }
}

impl Decode for JigsawJoint {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let name = BoundedString::<32767>::decode(input)?.0;
        Ok(Self::from_serialized(&name))
    }
}

/// `minecraft:set_jigsaw_block`: the jigsaw screen's fields for the block at `pos`.
/// The two priorities travel selection first, then placement.
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = sb::SET_JIGSAW_BLOCK)]
pub struct SetJigsawBlock {
    /// The block.
    pub pos: BlockPos,
    /// This jigsaw's name.
    pub name: Identifier,
    /// The jigsaw it attaches to.
    pub target: Identifier,
    /// The template pool facing the target.
    pub pool: Identifier,
    /// The block this jigsaw becomes when jigsaws are not kept (a block state string).
    pub final_state: String,
    /// The joint.
    pub joint: JigsawJoint,
    /// The selection priority.
    pub selection_priority: i32,
    /// The placement priority.
    pub placement_priority: i32,
}

impl Encode for SetJigsawBlock {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.pos.encode(out)?;
        self.name.encode(out)?;
        self.target.encode(out)?;
        self.pool.encode(out)?;
        crate::types::write_string(&self.final_state, 32767, out)?;
        self.joint.encode(out)?;
        VarInt(self.selection_priority).encode(out)?;
        VarInt(self.placement_priority).encode(out)
    }
}

impl Decode for SetJigsawBlock {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let pos = BlockPos::decode(input)?;
        let name = Identifier::decode(input)?;
        let target = Identifier::decode(input)?;
        let pool = Identifier::decode(input)?;
        let final_state = BoundedString::<32767>::decode(input)?.0;
        let joint = JigsawJoint::decode(input)?;
        let selection_priority = VarInt::decode(input)?.0;
        let placement_priority = VarInt::decode(input)?.0;
        Ok(Self {
            pos,
            name,
            target,
            pool,
            final_state,
            joint,
            selection_priority,
            placement_priority,
        })
    }
}

/// `minecraft:jigsaw_generate`: grow a structure from the jigsaw at `pos` (the screen's
/// Generate button).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Packet)]
#[packet(id = sb::JIGSAW_GENERATE)]
pub struct JigsawGenerate {
    /// The jigsaw block.
    pub pos: BlockPos,
    /// How many expansion levels to grow.
    pub levels: i32,
    /// Whether the placed pieces keep their jigsaw blocks.
    pub keep_jigsaws: bool,
}

impl Encode for JigsawGenerate {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.pos.encode(out)?;
        VarInt(self.levels).encode(out)?;
        self.keep_jigsaws.encode(out)
    }
}

impl Decode for JigsawGenerate {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let pos = BlockPos::decode(input)?;
        let levels = VarInt::decode(input)?.0;
        let keep_jigsaws = bool::decode(input)?;
        Ok(Self {
            pos,
            levels,
            keep_jigsaws,
        })
    }
}

// =============================================================================================
// Clientbound
// =============================================================================================

/// `minecraft:block_changed_ack`: every prediction up to `sequence` is settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::BLOCK_CHANGED_ACK)]
pub struct BlockChangedAck {
    /// The highest sequence number seen.
    pub sequence: VarInt,
}

/// `minecraft:block_destruction`: the crack overlay another entity is digging.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::BLOCK_DESTRUCTION)]
pub struct BlockDestruction {
    /// The digging entity (one overlay per entity).
    pub entity_id: VarInt,
    /// The block.
    pub pos: BlockPos,
    /// Stage 0..=9; anything else (vanilla sends 255 for -1) removes the overlay.
    pub progress: u8,
}

/// `minecraft:block_entity_data`: a block entity's update tag.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::BLOCK_ENTITY_DATA)]
pub struct BlockEntityData {
    /// The block.
    pub pos: BlockPos,
    /// `minecraft:block_entity_type` registry id.
    pub kind: VarInt,
    /// The update tag (a compound; vanilla rejects anything else).
    pub data: Nbt,
}

/// `minecraft:block_event`: chest lids, note blocks, pistons, bells and other block actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::BLOCK_EVENT)]
pub struct BlockEvent {
    /// The block.
    pub pos: BlockPos,
    /// Event type (block specific, e.g. 1 = "viewers changed" for chests).
    pub b0: u8,
    /// Event parameter (e.g. the number of viewers).
    pub b1: u8,
    /// `minecraft:block` registry id of the block (the client ignores events for another block).
    pub block: VarInt,
}

/// `minecraft:block_update`: one block changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::BLOCK_UPDATE)]
pub struct BlockUpdate {
    /// The block.
    pub pos: BlockPos,
    /// Global block state id.
    pub state: VarInt,
}

/// One change of a [`SectionBlocksUpdate`]: the position inside the section and the new state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SectionBlockChange {
    /// Local X, 0..=15.
    pub x: u8,
    /// Local Y, 0..=15.
    pub y: u8,
    /// Local Z, 0..=15.
    pub z: u8,
    /// Global block state id (at most 2^31 - 1, written in 52 bits).
    pub state: i32,
}

impl SectionBlockChange {
    /// The packed form, `state << 12 | x << 8 | z << 4 | y` (`SectionPos.sectionRelativePos`).
    pub fn pack(self) -> i64 {
        (i64::from(self.state) << 12)
            | i64::from(self.x & 15) << 8
            | i64::from(self.z & 15) << 4
            | i64::from(self.y & 15)
    }

    /// Unpacks [`Self::pack`]. The state is the low 32 bits of `packed >>> 12`, as in vanilla.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // vanilla's `(int)` cast
    pub fn unpack(packed: i64) -> Self {
        let position = (packed & 4095) as u16;
        Self {
            x: (position >> 8 & 15) as u8,
            y: (position & 15) as u8,
            z: (position >> 4 & 15) as u8,
            state: (((packed as u64) >> 12) as u32).cast_signed(),
        }
    }
}

/// `minecraft:section_blocks_update`: two or more changes in one section, each a `VarLong` of
/// [`SectionBlockChange::pack`].
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = cb::SECTION_BLOCKS_UPDATE)]
pub struct SectionBlocksUpdate {
    /// The section.
    pub section: SectionPos,
    /// The changes, in the server's order.
    pub changes: Vec<SectionBlockChange>,
}

impl Encode for SectionBlocksUpdate {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.section.encode(out)?;
        let len = i32::try_from(self.changes.len())
            .map_err(|_| EncodeError::CollectionTooLarge(self.changes.len()))?;
        VarInt(len).encode(out)?;
        self.changes
            .iter()
            .try_for_each(|change| VarLong(change.pack()).encode(out))
    }
}

impl Decode for SectionBlocksUpdate {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let section = SectionPos::decode(input)?;
        let count = read_length(input)?;
        let mut changes = Vec::with_capacity(count);
        for _ in 0..count {
            changes.push(SectionBlockChange::unpack(VarLong::decode(input)?.0));
        }
        Ok(Self { section, changes })
    }
}

/// One chunk's biome data in [`ChunksBiomes`]: the chunk position (a packed long) and the
/// serialized biome containers of its sections, bottom first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkBiomeData {
    /// The chunk.
    pub pos: ChunkPos,
    /// The biome containers' bytes.
    pub buffer: ByteArray,
}

/// `minecraft:chunks_biomes`: the biome containers of whole chunks, resent after
/// `/fillbiome`.
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = cb::CHUNKS_BIOMES)]
pub struct ChunksBiomes {
    /// The chunks, in the order given.
    pub chunks: Vec<ChunkBiomeData>,
}

impl Encode for ChunksBiomes {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        let len = i32::try_from(self.chunks.len())
            .map_err(|_| EncodeError::CollectionTooLarge(self.chunks.len()))?;
        VarInt(len).encode(out)?;
        for chunk in &self.chunks {
            chunk.pos.pack().encode(out)?;
            chunk.buffer.encode(out)?;
        }
        Ok(())
    }
}

impl Decode for ChunksBiomes {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let count = read_length(input)?;
        let mut chunks = Vec::with_capacity(count);
        for _ in 0..count {
            let pos = ChunkPos::unpack(i64::decode(input)?);
            let buffer = ByteArray::decode(input)?;
            chunks.push(ChunkBiomeData { pos, buffer });
        }
        Ok(Self { chunks })
    }
}

/// Level event ids used by block interaction (`LevelEvent`).
pub mod level_event {
    /// Break particles and sound; data = global state id of the broken state.
    pub const PARTICLES_AND_SOUND_DESTROY_BLOCK: i32 = 2001;
    /// Dig particles; data = 3D data value of the face being dug.
    pub const PARTICLES_DESTROY_PROGRESS: i32 = 2019;
    /// Dig particles and sound; data = 3D data value of the face being dug.
    pub const PARTICLES_AND_SOUND_DESTROY_PROGRESS: i32 = 2020;
}

/// `minecraft:level_event`: a client-side effect (particles, sounds) at a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::LEVEL_EVENT)]
pub struct LevelEvent {
    /// Event id (see [`level_event`]).
    pub event: i32,
    /// Where.
    pub pos: BlockPos,
    /// Event data.
    pub data: i32,
    /// Played at full volume everywhere (wither spawn, end portal, ...).
    pub global: bool,
}

/// `minecraft:open_sign_editor`: opens the sign editor for one side (preceded by a
/// `block_update` of the sign).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::OPEN_SIGN_EDITOR)]
pub struct OpenSignEditor {
    /// The sign.
    pub pos: BlockPos,
    /// The side to edit.
    pub side: SignSide,
}

/// `minecraft:open_book`: opens a written book on the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::OPEN_BOOK)]
pub struct OpenBook {
    /// The hand holding the book.
    pub hand: InteractionHand,
}

/// `SoundSource` ordinals.
pub mod sound_source {
    #![allow(missing_docs)] // named after the vanilla sources
    pub const MASTER: i32 = 0;
    pub const MUSIC: i32 = 1;
    pub const RECORDS: i32 = 2;
    pub const WEATHER: i32 = 3;
    pub const BLOCKS: i32 = 4;
    pub const HOSTILE: i32 = 5;
    pub const NEUTRAL: i32 = 6;
    pub const PLAYERS: i32 = 7;
    pub const AMBIENT: i32 = 8;
    pub const VOICE: i32 = 9;
    pub const UI: i32 = 10;
}

/// A sound event holder (`SoundEvent.STREAM_CODEC`): a registry reference written as
/// `VarInt id + 1`, or `VarInt 0` followed by an inline event.
#[derive(Debug, Clone, PartialEq)]
pub enum SoundEventRef {
    /// `minecraft:sound_event` registry id.
    Registry(i32),
    /// An inline sound event.
    Direct {
        /// The sound's identifier.
        location: Identifier,
        /// A fixed audible range in blocks; without one the range grows with the volume.
        fixed_range: Option<f32>,
    },
}

impl SoundEventRef {
    /// A registry holder for the `minecraft:sound_event` id `id`, or `None` when `id` cannot
    /// be one: the wire form is `id + 1` as a non-negative `VarInt`, so an id at or above
    /// `i32::MAX` (the sentinel of an absent sound event among them) has no encoding. An
    /// emitter with no holder plays nothing, like the official's `ifPresent`.
    pub fn registry(id: u32) -> Option<Self> {
        let id = i32::try_from(id).ok()?;
        id.checked_add(1)?;
        Some(Self::Registry(id))
    }
}

impl Encode for SoundEventRef {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::Registry(id) => {
                let raw = id
                    .checked_add(1)
                    .filter(|&raw| raw > 0)
                    .ok_or(EncodeError::InvalidValue("sound event id out of range"))?;
                VarInt(raw).encode(out)
            }
            Self::Direct {
                location,
                fixed_range,
            } => {
                VarInt(0).encode(out)?;
                location.encode(out)?;
                fixed_range.encode(out)
            }
        }
    }
}

impl Decode for SoundEventRef {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let raw = VarInt::decode(input)?.0;
        if raw == 0 {
            return Ok(Self::Direct {
                location: Identifier::decode(input)?,
                fixed_range: Option::decode(input)?,
            });
        }
        if raw < 0 {
            return Err(DecodeError::InvalidValue {
                what: "sound event holder",
                value: raw.into(),
            });
        }
        Ok(Self::Registry(raw - 1))
    }
}

/// Converts a coordinate to the fixed-point form of [`Sound`] (`(int)(coord * 8.0)`, saturating).
#[allow(clippy::cast_possible_truncation)] // saturating like Java's `(int)` cast
pub fn sound_coord(coord: f64) -> i32 {
    (coord * 8.0) as i32
}

/// `minecraft:sound`: a sound at a position (`ClientboundSoundPacket`).
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SOUND)]
pub struct Sound {
    /// The sound.
    pub sound: SoundEventRef,
    /// The source category (see [`sound_source`]; an ordinal out of range is an error for the
    /// client).
    pub source: VarInt,
    /// X × 8 (see [`sound_coord`]).
    pub x: i32,
    /// Y × 8.
    pub y: i32,
    /// Z × 8.
    pub z: i32,
    /// Volume.
    pub volume: f32,
    /// Pitch.
    pub pitch: f32,
    /// Seed of the sound variant choice.
    pub seed: i64,
}

/// `minecraft:stop_sound`: stops the sounds a player is hearing. A flags byte says which of
/// the two optional fields follow (bit 0: source, bit 1: sound). The sound is a plain
/// identifier, not a sound-event holder.
#[derive(Debug, Clone, PartialEq, Packet)]
#[packet(id = cb::STOP_SOUND)]
pub struct StopSound {
    /// The source category to stop, every one when absent.
    pub source: Option<VarInt>,
    /// The sound to stop, every one when absent.
    pub sound: Option<Identifier>,
}

impl Encode for StopSound {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        let mut flags = 0u8;
        if self.source.is_some() {
            flags |= 1;
        }
        if self.sound.is_some() {
            flags |= 2;
        }
        flags.encode(out)?;
        if let Some(source) = &self.source {
            source.encode(out)?;
        }
        if let Some(sound) = &self.sound {
            sound.encode(out)?;
        }
        Ok(())
    }
}

impl Decode for StopSound {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let flags = u8::decode(input)?;
        Ok(Self {
            source: (flags & 1 != 0)
                .then(|| VarInt::decode(input))
                .transpose()?,
            sound: (flags & 2 != 0)
                .then(|| Identifier::decode(input))
                .transpose()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_exact;
    use crate::packets::play::Serverbound;
    use crate::{Packet, encode_packet};
    use proptest::prelude::*;
    use std::fmt::Debug;

    fn enc<T: Encode>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.encode(&mut out).unwrap();
        out
    }

    fn round_trip<T: Encode + Decode + PartialEq + Debug>(value: &T) -> Vec<u8> {
        let bytes = enc(value);
        assert_eq!(&decode_exact::<T>(&bytes).unwrap(), value);
        bytes
    }

    #[test]
    fn stop_sound_layout_and_round_trip() {
        let packet = StopSound {
            source: Some(VarInt(4)),
            sound: Some(Identifier::minecraft("entity.pig.ambient").unwrap()),
        };
        let mut expected = vec![3, 4, 28];
        expected.extend_from_slice(b"minecraft:entity.pig.ambient");
        assert_eq!(round_trip(&packet), expected);
        assert_eq!(
            round_trip(&StopSound {
                source: None,
                sound: None
            }),
            [0]
        );
        let only_sound = StopSound {
            source: None,
            sound: Some(Identifier::minecraft("ui.button.click").unwrap()),
        };
        let mut expected = vec![2, 25];
        expected.extend_from_slice(b"minecraft:ui.button.click");
        assert_eq!(round_trip(&only_sound), expected);
    }

    fn serverbound<T: Encode + Packet>(packet: &T) -> Serverbound {
        Serverbound::decode_packet(&encode_packet(packet).unwrap()).unwrap()
    }

    #[test]
    fn player_action_layout_and_ordinals() {
        let packet = PlayerAction {
            action: PlayerActionKind::StopDestroyBlock,
            pos: BlockPos::new(0, 1, 0),
            face: direction::UP,
            sequence: VarInt(300),
        };
        assert_eq!(
            round_trip(&packet),
            [3, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0xAC, 0x02]
        );
        assert_eq!(serverbound(&packet), Serverbound::PlayerAction(packet));
        assert_eq!(PlayerActionKind::Stab.ordinal(), 8);
        assert!(PlayerActionKind::ChangeDestroyDirection.is_digging());
        assert!(!PlayerActionKind::DropItem.is_digging());
        // Ordinal 9 does not exist in 26.3 (it is 26.4's stab).
        assert!(
            crate::types::with_stack_decode_version(Some(plank_data::GameVersion::V26_3), || {
                decode_exact::<PlayerAction>(&[9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
            })
            .is_err()
        );
        // Faces wrap like `Direction.from3DDataValue`: 8 → 2 (north).
        let decoded = decode_exact::<PlayerAction>(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0]).unwrap();
        assert_eq!(decoded.face, direction::NORTH);
        let bad = PlayerAction { face: 6, ..packet };
        assert!(bad.encode(&mut Vec::new()).is_err());
    }

    #[test]
    fn player_action_ordinals_are_per_version() {
        use plank_data::GameVersion;

        use crate::types::{with_packet_encode_version, with_stack_decode_version};

        // 26.3: release 6, swap 7, stab 8, and no cancel.
        for (kind, ordinal) in [
            (PlayerActionKind::ReleaseUseItem, 6),
            (PlayerActionKind::SwapItemWithOffhand, 7),
            (PlayerActionKind::Stab, 8),
        ] {
            assert_eq!(kind.wire_ordinal(GameVersion::V26_3), Some(ordinal));
            assert_eq!(
                PlayerActionKind::from_wire(ordinal, GameVersion::V26_3),
                Some(kind)
            );
        }
        assert_eq!(
            PlayerActionKind::CancelUseItem.wire_ordinal(GameVersion::V26_3),
            None
        );
        assert_eq!(PlayerActionKind::from_wire(9, GameVersion::V26_3), None);

        // 26.4 inserted cancel at 7: swap is 8 and stab 9.
        for (kind, ordinal) in [
            (PlayerActionKind::ReleaseUseItem, 6),
            (PlayerActionKind::CancelUseItem, 7),
            (PlayerActionKind::SwapItemWithOffhand, 8),
            (PlayerActionKind::Stab, 9),
        ] {
            assert_eq!(kind.wire_ordinal(GameVersion::V26_4), Some(ordinal));
            assert_eq!(
                PlayerActionKind::from_wire(ordinal, GameVersion::V26_4),
                Some(kind)
            );
        }
        assert_eq!(PlayerActionKind::from_wire(10, GameVersion::V26_4), None);

        // The codec picks the mapping from the translation context: ordinal 7 is swap for a
        // 26.3 client and cancel for a 26.4 one.
        let decoded = with_stack_decode_version(Some(GameVersion::V26_3), || {
            decode_exact::<PlayerActionKind>(&[7])
        })
        .unwrap();
        assert_eq!(decoded, PlayerActionKind::SwapItemWithOffhand);
        assert_eq!(
            decode_exact::<PlayerActionKind>(&[7]).unwrap(),
            PlayerActionKind::CancelUseItem
        );
        let body = with_packet_encode_version(Some(GameVersion::V26_3), || {
            let mut out = Vec::new();
            PlayerActionKind::Stab.encode(&mut out).unwrap();
            out
        });
        assert_eq!(body, [8]);
    }

    #[test]
    fn use_item_on_layout() {
        let packet = UseItemOn {
            hand: InteractionHand::OffHand,
            hit: BlockHitResult {
                pos: BlockPos::new(1, 2, 3),
                face: direction::EAST,
                cursor: [1.0, 0.5, 0.0],
                inside: false,
                world_border_hit: true,
            },
            sequence: VarInt(7),
        };
        let bytes = round_trip(&packet);
        let mut expected = vec![1];
        expected.extend_from_slice(&BlockPos::new(1, 2, 3).pack().to_be_bytes());
        expected.push(5);
        expected.extend_from_slice(&1.0f32.to_be_bytes());
        expected.extend_from_slice(&0.5f32.to_be_bytes());
        expected.extend_from_slice(&0.0f32.to_be_bytes());
        expected.extend_from_slice(&[0, 1, 7]);
        assert_eq!(bytes, expected);
        assert_eq!(packet.hit.location().x, 2.0);
        assert_eq!(serverbound(&packet), Serverbound::UseItemOn(packet));
        // Unknown hands decode as the main hand.
        let mut forged = bytes.clone();
        forged[0] = 5;
        assert_eq!(
            decode_exact::<UseItemOn>(&forged).unwrap().hand,
            InteractionHand::MainHand
        );
    }

    #[test]
    fn use_item_layout() {
        let packet = UseItem {
            hand: InteractionHand::MainHand,
            sequence: VarInt(2),
            yaw: 90.0,
            pitch: -45.0,
        };
        let bytes = round_trip(&packet);
        assert_eq!(&bytes[..2], [0, 2]);
        assert_eq!(bytes.len(), 10);
        assert_eq!(serverbound(&packet), Serverbound::UseItem(packet));
    }

    #[test]
    fn sign_update_has_four_lines_and_the_side_last() {
        let packet = SignUpdate {
            pos: BlockPos::new(0, 0, 0),
            lines: ["a".into(), String::new(), "§cred".into(), "d".into()],
            side: SignSide::Front,
        };
        let bytes = round_trip(&packet);
        assert_eq!(bytes[8..12], [1, b'a', 0, 6]);
        assert_eq!(*bytes.last().unwrap(), 1);
        assert_eq!(
            serverbound(&packet),
            Serverbound::SignUpdate(packet.clone())
        );
        // A line over 384 units is rejected both ways.
        let long = SignUpdate {
            lines: ["x".repeat(385), String::new(), String::new(), String::new()],
            ..packet
        };
        assert!(long.encode(&mut Vec::new()).is_err());
        let mut forged = vec![0; 8];
        forged.extend_from_slice(&[0x81, 0x03]);
        forged.extend(std::iter::repeat_n(b'x', 385));
        forged.extend_from_slice(&[0, 0, 0, 0]);
        assert!(decode_exact::<SignUpdate>(&forged).is_err());
    }

    #[test]
    fn clientbound_block_packets_layout() {
        let pos = BlockPos::new(-1, 64, 3);
        let packed = pos.pack().to_be_bytes();

        assert_eq!(
            round_trip(&BlockChangedAck {
                sequence: VarInt(5)
            }),
            [5]
        );

        let destruction = round_trip(&BlockDestruction {
            entity_id: VarInt(9),
            pos,
            progress: 255,
        });
        assert_eq!(destruction[0], 9);
        assert_eq!(destruction[1..9], packed);
        assert_eq!(destruction[9], 255);

        let update = round_trip(&BlockUpdate {
            pos,
            state: VarInt(1),
        });
        assert_eq!(update[8], 1);

        let event = round_trip(&BlockEvent {
            pos,
            b0: 1,
            b1: 2,
            block: VarInt(200),
        });
        assert_eq!(event[8..], [1, 2, 0xC8, 0x01]);

        let level_event = round_trip(&LevelEvent {
            event: level_event::PARTICLES_AND_SOUND_DESTROY_BLOCK,
            pos,
            data: 1,
            global: false,
        });
        assert_eq!(level_event[..4], 2001i32.to_be_bytes());
        assert_eq!(level_event.len(), 4 + 8 + 4 + 1);

        let editor = round_trip(&OpenSignEditor {
            pos,
            side: SignSide::Back,
        });
        assert_eq!(editor[8], 0);

        let data = round_trip(&BlockEntityData {
            pos,
            kind: VarInt(7),
            data: Nbt(Some(plank_nbt::Tag::Compound(plank_nbt::Compound::new()))),
        });
        assert_eq!(data[8..], [7, 10, 0]);
    }

    #[test]
    fn set_command_block_layout() {
        // `ServerboundSetCommandBlockPacket`: position, command, the mode as a `VarInt`
        // ordinal (SEQUENCE 0, AUTO 1, REDSTONE 2), then one flags byte (track 1,
        // conditional 2, automatic 4).
        let packet = SetCommandBlock {
            pos: BlockPos::new(1, 64, -3),
            command: BoundedString("say hi".to_owned()),
            mode: CommandBlockMode::Auto,
            track_output: true,
            conditional: false,
            automatic: true,
        };
        let bytes = round_trip(&packet);
        assert_eq!(bytes[8], 6);
        assert_eq!(bytes[9..15], [0x73, 0x61, 0x79, 0x20, 0x68, 0x69]);
        // The ordinal byte and the flags byte close the packet: 1 (mode AUTO) and
        // 1 | 4 (tracked, automatic).
        assert_eq!(bytes[bytes.len() - 2..], [1, 1 | 4]);
        for mode in [
            CommandBlockMode::Sequence,
            CommandBlockMode::Auto,
            CommandBlockMode::Redstone,
        ] {
            let packet = SetCommandBlock {
                mode,
                track_output: false,
                conditional: true,
                automatic: false,
                ..packet.clone()
            };
            let bytes = round_trip(&packet);
            assert_eq!(bytes[bytes.len() - 1], 2, "conditional only");
        }
        // An ordinal past the enum is rejected, like vanilla's `readEnum`.
        let mut bad = round_trip(&packet);
        let last = bad.len() - 2;
        bad[last] = 3;
        assert!(decode_exact::<SetCommandBlock>(&bad).is_err());
    }

    #[test]
    fn set_command_minecart_layout() {
        // `ServerboundSetCommandMinecartPacket`: the entity id, the command, one boolean.
        let packet = SetCommandMinecart {
            entity: VarInt(42),
            command: BoundedString("say hi".to_owned()),
            track_output: true,
        };
        let bytes = round_trip(&packet);
        assert_eq!(bytes[..], [42, 6, 0x73, 0x61, 0x79, 0x20, 0x68, 0x69, 1]);
        let off = SetCommandMinecart {
            track_output: false,
            ..packet
        };
        let bytes = round_trip(&off);
        assert_eq!(bytes[bytes.len() - 1], 0);
    }

    #[test]
    fn section_blocks_update_packing() {
        let change = SectionBlockChange {
            x: 1,
            y: 2,
            z: 3,
            state: 1,
        };
        assert_eq!(change.pack(), 1 << 12 | 1 << 8 | 3 << 4 | 2);
        assert_eq!(SectionBlockChange::unpack(change.pack()), change);
        let packet = SectionBlocksUpdate {
            section: SectionPos::new(-1, -4, 2),
            changes: vec![
                change,
                SectionBlockChange {
                    state: 30_000,
                    ..change
                },
            ],
        };
        let bytes = round_trip(&packet);
        assert_eq!(
            bytes[..8],
            crate::types::pack_section_pos(SectionPos::new(-1, -4, 2)).to_be_bytes()
        );
        assert_eq!(bytes[8], 2);
    }

    #[test]
    fn sound_layout() {
        let packet = Sound {
            sound: SoundEventRef::Registry(0),
            source: VarInt(sound_source::BLOCKS),
            x: sound_coord(0.5),
            y: sound_coord(64.5),
            z: sound_coord(-0.5),
            volume: 1.0,
            pitch: 0.8,
            seed: -1,
        };
        let bytes = round_trip(&packet);
        assert_eq!(bytes[..2], [1, 4]);
        assert_eq!(bytes[2..6], 4i32.to_be_bytes());
        assert_eq!(bytes[10..14], (-4i32).to_be_bytes());
        let direct = Sound {
            sound: SoundEventRef::Direct {
                location: Identifier::minecraft("block.stone.break").unwrap(),
                fixed_range: Some(16.0),
            },
            ..packet
        };
        let bytes = round_trip(&direct);
        assert_eq!(bytes[0], 0);
        assert!(decode_exact::<SoundEventRef>(&[0x7F]).is_ok());
        assert!(decode_exact::<SoundEventRef>(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]).is_err());
        assert!(SoundEventRef::Registry(-1).encode(&mut Vec::new()).is_err());
    }

    #[test]
    fn registry_holder_constructor_rejects_unencodable_ids() {
        assert_eq!(SoundEventRef::registry(0), Some(SoundEventRef::Registry(0)));
        assert_eq!(
            SoundEventRef::registry(i32::MAX as u32 - 1),
            Some(SoundEventRef::Registry(i32::MAX - 1))
        );
        // The wire form is `id + 1`: i32::MAX overflows it, and u32::MAX (the absent sound
        // event sentinel) is past it.
        assert_eq!(SoundEventRef::registry(i32::MAX as u32), None);
        assert_eq!(SoundEventRef::registry(u32::MAX), None);
        for id in [0, 1, 42, i32::MAX as u32 - 1] {
            let holder = SoundEventRef::registry(id).unwrap();
            assert!(holder.encode(&mut Vec::new()).is_ok(), "{id}");
        }
    }

    proptest! {
        #[test]
        fn section_change_round_trip(
            x in 0u8..16, y in 0u8..16, z in 0u8..16, state in 0..i32::MAX,
        ) {
            let change = SectionBlockChange { x, y, z, state };
            prop_assert_eq!(SectionBlockChange::unpack(change.pack()), change);
        }

        #[test]
        fn section_pos_round_trip(
            x in -(1i32 << 21)..(1i32 << 21),
            y in -(1i32 << 19)..(1i32 << 19),
            z in -(1i32 << 21)..(1i32 << 21),
        ) {
            let pos = SectionPos::new(x, y, z);
            prop_assert_eq!(decode_exact::<SectionPos>(&enc(&pos)).unwrap(), pos);
        }

        #[test]
        fn block_interaction_round_trip(
            action in 0..9i32,
            face in 0u8..6,
            sequence in any::<i32>(),
            cursor in (0.0f32..1.0, 0.0f32..1.0, 0.0f32..1.0),
            flags in any::<(bool, bool, bool)>(),
            pos in (-30_000_000i32..30_000_000, -2048i32..2048, -30_000_000i32..30_000_000),
        ) {
            let pos = BlockPos::new(pos.0, pos.1, pos.2);
            let action = PlayerAction {
                action: PlayerActionKind::ALL[usize::try_from(action).unwrap()],
                pos,
                face,
                sequence: VarInt(sequence),
            };
            prop_assert_eq!(decode_exact::<PlayerAction>(&enc(&action)).unwrap(), action);
            let use_on = UseItemOn {
                hand: if flags.0 { InteractionHand::OffHand } else { InteractionHand::MainHand },
                hit: BlockHitResult {
                    pos,
                    face,
                    cursor: [cursor.0, cursor.1, cursor.2],
                    inside: flags.1,
                    world_border_hit: flags.2,
                },
                sequence: VarInt(sequence),
            };
            prop_assert_eq!(decode_exact::<UseItemOn>(&enc(&use_on)).unwrap(), use_on);
        }
    }

    #[test]
    #[allow(
        clippy::cast_sign_loss,
        reason = "the raw bytes are signed axis values on purpose"
    )]
    fn set_structure_block_round_trip_and_clamps() {
        let packet = SetStructureBlock {
            pos: BlockPos::new(1, 64, -2),
            update_type: StructureUpdateType::SaveArea,
            mode: StructureModeKind::Save,
            name: "minecraft:example".to_owned(),
            offset: (-48, 1, 48),
            size: (0, 48, 3),
            mirror: StructureMirror::LeftRight,
            rotation: StructureRotation::Clockwise90,
            data: "meta".to_owned(),
            integrity: 0.5,
            seed: -7,
            ignore_entities: true,
            show_air: false,
            show_bounding_box: true,
            strict: true,
        };
        round_trip(&packet);
        assert_eq!(
            encode_packet(&packet).unwrap()[0],
            u8::try_from(sb::SET_STRUCTURE_BLOCK).unwrap()
        );
        assert_eq!(
            serverbound(&packet),
            Serverbound::SetStructureBlock(packet.clone())
        );

        // The decode clamps the offset bytes to -48..=48, the size bytes to 0..=48 and
        // the integrity to 0..=1, and the rotation id wraps (ByIdMap WRAP).
        //
        // Body layout: pos (8 bytes), update type (1), mode (1), name (length byte +
        // 17 chars), six offset/size bytes, mirror (1), rotation (1), data (length
        // byte + "meta"), integrity (4 BE), seed, flags.
        let mut raw = enc(&packet);
        let offset_at = 8 + 1 + 1 + 1 + 17;
        raw[offset_at] = 100u8; // offset x byte -> 48
        raw[offset_at + 1] = (-100i8) as u8; // offset y byte -> -48
        raw[offset_at + 3] = (-5i8) as u8; // size x byte -> 0
        raw[offset_at + 4] = 99; // size y byte -> 48
        let decoded = decode_exact::<SetStructureBlock>(&raw).unwrap();
        assert_eq!(decoded.offset, (48, -48, 48));
        assert_eq!(decoded.size, (0, 48, 3));

        // An integrity past 1 clamps, and a rotation id past 3 wraps modulo 4.
        let mirror_at = offset_at + 6;
        raw[mirror_at + 1] = 5;
        let integrity_at = mirror_at + 2 + 1 + 4;
        raw[integrity_at..integrity_at + 4].copy_from_slice(&2.0f32.to_be_bytes());
        let decoded = decode_exact::<SetStructureBlock>(&raw).unwrap();
        assert_eq!(decoded.integrity, 1.0);
        assert_eq!(decoded.rotation, StructureRotation::Clockwise90);

        // An enum ordinal out of range is a decode error (update type, mode, mirror).
        for at in [8, 9, mirror_at] {
            let mut bad = enc(&packet);
            bad[at] = 9;
            assert!(
                decode_exact::<SetStructureBlock>(&bad).is_err(),
                "ordinal 9 at byte {at} must not decode"
            );
        }
    }

    #[test]
    fn set_jigsaw_block_round_trip_and_joint_default() {
        let packet = SetJigsawBlock {
            pos: BlockPos::new(1, 64, -2),
            name: Identifier::parse("bottom").unwrap(),
            target: Identifier::parse("minecraft:top").unwrap(),
            pool: Identifier::parse("village/plains/houses").unwrap(),
            final_state: "minecraft:stone".to_owned(),
            joint: JigsawJoint::Rollable,
            selection_priority: -2,
            placement_priority: 3,
        };
        round_trip(&packet);
        assert_eq!(
            encode_packet(&packet).unwrap()[0],
            u8::try_from(sb::SET_JIGSAW_BLOCK).unwrap()
        );
        assert_eq!(
            serverbound(&packet),
            Serverbound::SetJigsawBlock(packet.clone())
        );

        // The joint travels as its serialized name; an unreadable name decodes as
        // aligned (the packet constructor's `byName` default).
        let mut raw = enc(&packet);
        let joint_at = raw
            .windows(8)
            .position(|w| w == b"rollable")
            .expect("the joint name on the wire");
        raw[joint_at..joint_at + 8].copy_from_slice(b"sideways");
        let decoded = decode_exact::<SetJigsawBlock>(&raw).unwrap();
        assert_eq!(decoded.joint, JigsawJoint::Aligned);
        assert_eq!(decoded.selection_priority, -2);
        assert_eq!(decoded.placement_priority, 3);
    }

    #[test]
    fn jigsaw_generate_round_trip() {
        let packet = JigsawGenerate {
            pos: BlockPos::new(-3, 64, 2),
            levels: 3,
            keep_jigsaws: true,
        };
        round_trip(&packet);
        assert_eq!(
            encode_packet(&packet).unwrap()[0],
            u8::try_from(sb::JIGSAW_GENERATE).unwrap()
        );
        assert_eq!(serverbound(&packet), Serverbound::JigsawGenerate(packet));
        let decoded = decode_exact::<JigsawGenerate>(&enc(&JigsawGenerate {
            levels: -1,
            keep_jigsaws: false,
            ..packet
        }))
        .unwrap();
        assert_eq!(decoded.levels, -1);
        assert!(!decoded.keep_jigsaws);
    }
}
