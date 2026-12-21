//! Structure blocks: the saved fields of `StructureBlockEntity` and the `mode` of their
//! block state (vanilla `StructureBlock`).
//!
//! The block entity's fields live in its NBT compound, written always (vanilla saves every
//! key): [`Fields::decode`] is `loadAdditional`, with its defaults for missing keys (the
//! offset defaults to `(0, 1, 0)`, an unreadable mode to `DATA`), its clamps on the offset
//! (-48..=48 per axis) and the size (0..=48), and its name parsing (an empty or unparsable
//! name is no name; a bare path gains the `minecraft:` namespace). [`Fields::encode`] is the
//! matching `saveAdditional`, with the legacy enum constant names (`SAVE`, `LEFT_RIGHT`,
//! `CLOCKWISE_90`, ...). A fresh block entity takes its mode from its block (the default
//! state is `LOAD`); [`Fields::fresh`] with [`mode_of`].
//!
//! Writing the fields syncs the block state's `mode` to the encoded one, as vanilla's
//! `setMode` and `loadAdditional` do (`updateBlockState`, a client-only block update).
//!
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Identifier};

use super::families::state;
use crate::entity::events::EntityEvent;
use crate::redstone::signal::has_neighbor_signal;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;

/// `StructureBlockEntity.MAX_OFFSET_PER_AXIS` and `MAX_SIZE_PER_AXIS`.
pub const MAX_PER_AXIS: i32 = 48;

/// The block's mode (`StructureMode`), by the state's `mode` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `SAVE`: write the area to a template.
    Save,
    /// `LOAD`: place a template.
    Load,
    /// `CORNER`: a placement and size marker.
    Corner,
    /// `DATA`: a game-logic marker.
    Data,
}

impl Mode {
    /// The legacy (NBT) name: the enum constant name.
    pub const fn legacy_name(self) -> &'static str {
        match self {
            Self::Save => "SAVE",
            Self::Load => "LOAD",
            Self::Corner => "CORNER",
            Self::Data => "DATA",
        }
    }

    /// The property value name.
    pub const fn property(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::Load => "load",
            Self::Corner => "corner",
            Self::Data => "data",
        }
    }

    /// The property value name decoded (the packet's enum ordinal is the declaration order).
    pub fn from_property(value: &str) -> Option<Self> {
        match value {
            "save" => Some(Self::Save),
            "load" => Some(Self::Load),
            "corner" => Some(Self::Corner),
            "data" => Some(Self::Data),
            _ => None,
        }
    }

    /// The legacy name decoded; anything else is `None` (the load default applies).
    pub fn from_legacy(name: &str) -> Option<Self> {
        match name {
            "SAVE" => Some(Self::Save),
            "LOAD" => Some(Self::Load),
            "CORNER" => Some(Self::Corner),
            "DATA" => Some(Self::Data),
            _ => None,
        }
    }
}

/// The mirror of a placed template (`Mirror`), by its legacy name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mirror {
    /// `NONE`.
    #[default]
    None,
    /// `LEFT_RIGHT`.
    LeftRight,
    /// `FRONT_BACK`.
    FrontBack,
}

impl Mirror {
    /// The legacy (NBT) name.
    pub const fn legacy_name(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::LeftRight => "LEFT_RIGHT",
            Self::FrontBack => "FRONT_BACK",
        }
    }

    /// The legacy name decoded.
    pub fn from_legacy(name: &str) -> Option<Self> {
        match name {
            "NONE" => Some(Self::None),
            "LEFT_RIGHT" => Some(Self::LeftRight),
            "FRONT_BACK" => Some(Self::FrontBack),
            _ => None,
        }
    }
}

/// The rotation of a placed template (`Rotation`), by its legacy name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rotation {
    /// `NONE`.
    #[default]
    None,
    /// `CLOCKWISE_90`.
    Clockwise90,
    /// `CLOCKWISE_180`.
    Clockwise180,
    /// `COUNTERCLOCKWISE_90`.
    Counterclockwise90,
}

impl Rotation {
    /// The legacy (NBT) name.
    pub const fn legacy_name(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Clockwise90 => "CLOCKWISE_90",
            Self::Clockwise180 => "CLOCKWISE_180",
            Self::Counterclockwise90 => "COUNTERCLOCKWISE_90",
        }
    }

    /// The legacy name decoded.
    pub fn from_legacy(name: &str) -> Option<Self> {
        match name {
            "NONE" => Some(Self::None),
            "CLOCKWISE_90" => Some(Self::Clockwise90),
            "CLOCKWISE_180" => Some(Self::Clockwise180),
            "COUNTERCLOCKWISE_90" => Some(Self::Counterclockwise90),
            _ => None,
        }
    }
}

/// Whether `state` is a structure block.
pub fn is_structure_block(state: u16) -> bool {
    state::name(state) == "minecraft:structure_block"
}

/// The mode of `state` (`StructureBlock.MODE`; the default state is `LOAD`).
pub fn mode_of(state: u16) -> Mode {
    state::get(state, "mode")
        .and_then(Mode::from_property)
        .unwrap_or(Mode::Load)
}

/// The state of a structure block with `mode`.
fn with_mode(state: u16, mode: Mode) -> u16 {
    state::with(state, "mode", mode.property())
}

/// The saved fields of a structure block entity.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of the saved keys"
)]
pub struct Fields {
    /// `name`: the structure name as its identifier text, or empty when it has none.
    pub name: String,
    /// `author`.
    pub author: String,
    /// `metadata`.
    pub metadata: String,
    /// `posX`/`posY`/`posZ`: the area's offset from the block.
    pub pos: (i32, i32, i32),
    /// `sizeX`/`sizeY`/`sizeZ`: the area's size.
    pub size: (i32, i32, i32),
    /// `rotation`.
    pub rotation: Rotation,
    /// `mirror`.
    pub mirror: Mirror,
    /// `mode`.
    pub mode: Mode,
    /// `ignoreEntities` (default true).
    pub ignore_entities: bool,
    /// `strict` (default false).
    pub strict: bool,
    /// `powered` (default false).
    pub powered: bool,
    /// `showair` (default false).
    pub show_air: bool,
    /// `showboundingbox` (default true).
    pub show_bounding_box: bool,
    /// `integrity` (default 1.0; not clamped on load).
    pub integrity: f32,
    /// `seed` (default 0).
    pub seed: i64,
}

impl Fields {
    /// `loadAdditional` over `nbt`, with its defaults for missing keys and its clamps.
    pub fn decode(nbt: &Compound) -> Self {
        Self::decode_inner(nbt, true)
    }

    /// The live fields of a block entity in the world: the same defaults and parsing as
    /// [`Fields::decode`], but without the load clamps. A corner scan writes its measured
    /// offset and size straight into the live entity, and later live actions use them as
    /// measured; the clamp returns when the chunk (or a template) loads the entity again.
    pub fn decode_live(nbt: &Compound) -> Self {
        Self::decode_inner(nbt, false)
    }

    fn decode_inner(nbt: &Compound, clamp_limits: bool) -> Self {
        let clamp = |key: &str, default: i32, min: i32, max: i32| {
            let value = nbt.int(key).unwrap_or(default);
            if clamp_limits {
                value.clamp(min, max)
            } else {
                value
            }
        };
        let mut fields = Self {
            name: String::new(),
            author: nbt.string("author").unwrap_or_default().to_owned(),
            metadata: nbt.string("metadata").unwrap_or_default().to_owned(),
            pos: (
                clamp("posX", 0, -MAX_PER_AXIS, MAX_PER_AXIS),
                clamp("posY", 1, -MAX_PER_AXIS, MAX_PER_AXIS),
                clamp("posZ", 0, -MAX_PER_AXIS, MAX_PER_AXIS),
            ),
            size: (
                clamp("sizeX", 0, 0, MAX_PER_AXIS),
                clamp("sizeY", 0, 0, MAX_PER_AXIS),
                clamp("sizeZ", 0, 0, MAX_PER_AXIS),
            ),
            rotation: nbt
                .string("rotation")
                .and_then(Rotation::from_legacy)
                .unwrap_or_default(),
            mirror: nbt
                .string("mirror")
                .and_then(Mirror::from_legacy)
                .unwrap_or_default(),
            mode: nbt
                .string("mode")
                .and_then(Mode::from_legacy)
                .unwrap_or(Mode::Data),
            ignore_entities: nbt.boolean("ignoreEntities").unwrap_or(true),
            strict: nbt.boolean("strict").unwrap_or(false),
            powered: nbt.boolean("powered").unwrap_or(false),
            show_air: nbt.boolean("showair").unwrap_or(false),
            show_bounding_box: nbt.boolean("showboundingbox").unwrap_or(true),
            integrity: nbt.float("integrity").unwrap_or(1.0),
            seed: nbt.long("seed").unwrap_or(0),
        };
        // `setStructureName(input.getStringOr("name", ""))`.
        fields.set_structure_name(nbt.string("name").unwrap_or_default());
        fields
    }

    /// A fresh block entity's fields, with `mode` from its block ([`mode_of`]).
    pub fn fresh(mode: Mode) -> Self {
        Self {
            name: String::new(),
            author: String::new(),
            metadata: String::new(),
            pos: (0, 1, 0),
            size: (0, 0, 0),
            rotation: Rotation::None,
            mirror: Mirror::None,
            mode,
            ignore_entities: true,
            strict: false,
            powered: false,
            show_air: false,
            show_bounding_box: true,
            integrity: 1.0,
            seed: 0,
        }
    }

    /// `saveAdditional`, into `out` in place: every key is always written.
    pub fn encode(&self, out: &mut Compound) {
        out.insert("name", Tag::String(self.name.clone()));
        out.insert("author", Tag::String(self.author.clone()));
        out.insert("metadata", Tag::String(self.metadata.clone()));
        out.insert("posX", Tag::Int(self.pos.0));
        out.insert("posY", Tag::Int(self.pos.1));
        out.insert("posZ", Tag::Int(self.pos.2));
        out.insert("sizeX", Tag::Int(self.size.0));
        out.insert("sizeY", Tag::Int(self.size.1));
        out.insert("sizeZ", Tag::Int(self.size.2));
        out.insert(
            "rotation",
            Tag::String(self.rotation.legacy_name().to_owned()),
        );
        out.insert("mirror", Tag::String(self.mirror.legacy_name().to_owned()));
        out.insert("mode", Tag::String(self.mode.legacy_name().to_owned()));
        out.insert("ignoreEntities", Tag::Byte(i8::from(self.ignore_entities)));
        out.insert("strict", Tag::Byte(i8::from(self.strict)));
        out.insert("powered", Tag::Byte(i8::from(self.powered)));
        out.insert("showair", Tag::Byte(i8::from(self.show_air)));
        out.insert(
            "showboundingbox",
            Tag::Byte(i8::from(self.show_bounding_box)),
        );
        out.insert("integrity", Tag::Float(self.integrity));
        out.insert("seed", Tag::Long(self.seed));
    }

    /// The fields a fresh block entity of a block with mode `mode` saves.
    pub fn fresh_fields(mode: Mode) -> Compound {
        let mut out = Compound::new();
        Self::fresh(mode).encode(&mut out);
        out
    }

    /// `setStructureName(String)`: an empty name is no name; a name that does not parse as
    /// an identifier is no name; a bare path gains the default namespace.
    pub fn set_structure_name(&mut self, name: &str) {
        self.name = if name.is_empty() {
            String::new()
        } else {
            Identifier::parse(name).map_or_else(|_| String::new(), |id| id.to_string())
        };
    }

    /// The structure name as an identifier (`hasStructureName` when `Some`).
    pub fn structure_name(&self) -> Option<Identifier> {
        if self.name.is_empty() {
            None
        } else {
            Identifier::parse(&self.name).ok()
        }
    }

    /// Whether the block has a structure name.
    pub fn has_structure_name(&self) -> bool {
        !self.name.is_empty()
    }

    /// `createdBy`: the author's plain-text name is the placer.
    pub fn created_by(&mut self, name: &str) {
        self.author.clear();
        self.author.push_str(name);
    }
}

/// The fields of the structure block entity at `pos`, when it has one: a live read, so
/// a detected offset or size past the edit limit is kept whole.
pub fn fields(world: &dyn BlockWorld, pos: BlockPos) -> Option<Fields> {
    world
        .block_entity(pos)
        .map(|entity| Fields::decode_live(&entity.nbt))
}

/// Writes `fields` back into the block entity at `pos` (marking it changed, like vanilla's
/// `setChanged`), and syncs the block state's mode when it differs (`updateBlockState`).
pub fn write_fields(world: &mut dyn BlockWorld, pos: BlockPos, fields: &Fields) {
    if let Some(entity) = world.block_entity_mut(pos) {
        fields.encode(&mut entity.nbt);
    } else {
        return;
    }
    sync_mode_state(world, pos, fields.mode);
}

/// Writes `fields` back quietly (the chunk does not become unsaved, as vanilla changes the
/// `powered` flag without `setChanged`), still syncing the state's mode. The mode never
/// changes through this path in vanilla; it is kept for symmetry with [`write_fields`].
pub fn write_fields_quiet(world: &mut dyn BlockWorld, pos: BlockPos, fields: &Fields) {
    if let Some(entity) = world.block_entity_quiet_mut(pos) {
        fields.encode(&mut entity.nbt);
    } else {
        return;
    }
    sync_mode_state(world, pos, fields.mode);
}

/// Changes one part of the fields at `pos` and writes them back marked.
pub fn with_fields<R>(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    change: impl FnOnce(&mut Fields) -> R,
) -> Option<R> {
    let mut fields = fields(world.as_dyn(), pos)?;
    let result = change(&mut fields);
    write_fields(world, pos, &fields);
    Some(result)
}

/// Changes one part of the fields at `pos` and writes them back quietly.
pub fn with_fields_quiet<R>(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    change: impl FnOnce(&mut Fields) -> R,
) -> Option<R> {
    let mut fields = fields(world.as_dyn(), pos)?;
    let result = change(&mut fields);
    write_fields_quiet(world, pos, &fields);
    Some(result)
}

/// `updateBlockState`: a structure block whose state mode differs from `mode` is rewritten
/// with a client-only update (flag 2).
fn sync_mode_state(world: &mut dyn BlockWorld, pos: BlockPos, mode: Mode) {
    let state = world.state(pos);
    if is_structure_block(state) && mode_of(state) != mode {
        world.set_block_default(pos, with_mode(state, mode), UpdateFlags::CLIENTS);
    }
}

/// `setMode`: the field and the block state change together.
pub fn set_mode(world: &mut dyn BlockWorld, pos: BlockPos, mode: Mode) {
    with_fields(world, pos, |fields| {
        fields.mode = mode;
    });
}

/// `StructureBlock.setPlacedBy`: the placer is the author. The name is lent by the
/// application through the world context (`placer_name`); without one (a command placement)
/// the author stays as the item data left it.
pub fn set_placed_by(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(name) = world.context_ref().placer_name.clone() else {
        return;
    };
    with_fields_quiet(world, pos, |fields| {
        fields.created_by(&name);
    });
}

/// `StructureBlock.neighborChanged`: on a rising power edge the block is powered and
/// triggered (the application saves or loads, unloads a corner, or does nothing for a
/// data marker); on a falling edge it is unpowered. The flag changes quietly, as in
/// vanilla.
pub fn neighbor_changed(world: &mut dyn BlockWorld, pos: BlockPos) {
    let should_trigger = has_neighbor_signal(world.as_dyn(), pos);
    let Some(was_powered) = with_fields_quiet(world, pos, |fields| {
        let was = fields.powered;
        fields.powered = should_trigger;
        was
    }) else {
        return;
    };
    if should_trigger && !was_powered {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::StructureBlockTrigger { pos });
    }
}

/// `BoundingBoxRenderable.Mode` of a structure block entity (`renderMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderMode {
    /// Nothing is drawn.
    None,
    /// The area box.
    Box,
    /// The area box and the invisible blocks inside it.
    BoxAndInvisibleBlocks,
}

/// `renderMode`: only SAVE and LOAD draw; a SAVE block that shows air draws the invisible
/// blocks too; a SAVE block draws its box even with the box hidden, a LOAD block hidden
/// draws nothing.
pub fn render_mode(fields: &Fields) -> RenderMode {
    if fields.mode != Mode::Save && fields.mode != Mode::Load {
        return RenderMode::None;
    }
    if fields.mode == Mode::Save && fields.show_air {
        return RenderMode::BoxAndInvisibleBlocks;
    }
    if fields.mode != Mode::Save && !fields.show_bounding_box {
        RenderMode::None
    } else {
        RenderMode::Box
    }
}

/// `StructureBlockEntity.SCAN_CORNER_BLOCKS_RANGE`: the scan for corner blocks is a cube
/// of this half-width around the block, over the level's full height.
pub const SCAN_RANGE: i32 = 80;

/// `detectSize`: in SAVE mode, the corner blocks with the same structure name within
/// [`SCAN_RANGE`] (over the level's full height) enclose the area; when the enclosure is
/// more than a block thick on every axis, the offset and size are taken from it (the block
/// itself sits just inside its min corner). With a single corner the block itself joins
/// the enclosure. Returns whether the size was detected.
pub fn detect_size(world: &mut dyn BlockWorld, pos: BlockPos) -> bool {
    let Some(before) = fields(world.as_dyn(), pos) else {
        return false;
    };
    if before.mode != Mode::Save {
        return false;
    }
    let min = BlockPos::new(pos.x - SCAN_RANGE, world.min_y(), pos.z - SCAN_RANGE);
    let max = BlockPos::new(
        pos.x + SCAN_RANGE,
        world.min_y() + world.height() - 1,
        pos.z + SCAN_RANGE,
    );
    let name = before.structure_name();
    let mut corners: Vec<BlockPos> = Vec::new();
    world.for_each_state(min, max, &mut |at, state| {
        if is_structure_block(state)
            && let Some(entity) = world.block_entity(at)
        {
            let corner = Fields::decode_live(&entity.nbt);
            if corner.mode == Mode::Corner && corner.structure_name() == name {
                corners.push(at);
            }
        }
    });
    if corners.is_empty() {
        return false;
    }
    // The enclosing box of the corners, encapsulating the block itself when there is one.
    let (lo, hi) = if corners.len() == 1 {
        (
            BlockPos::new(
                corners[0].x.min(pos.x),
                corners[0].y.min(pos.y),
                corners[0].z.min(pos.z),
            ),
            BlockPos::new(
                corners[0].x.max(pos.x),
                corners[0].y.max(pos.y),
                corners[0].z.max(pos.z),
            ),
        )
    } else {
        let mut lo = corners[0];
        let mut hi = corners[0];
        for corner in &corners[1..] {
            lo = BlockPos::new(lo.x.min(corner.x), lo.y.min(corner.y), lo.z.min(corner.z));
            hi = BlockPos::new(hi.x.max(corner.x), hi.y.max(corner.y), hi.z.max(corner.z));
        }
        (lo, hi)
    };
    let delta = (hi.x - lo.x, hi.y - lo.y, hi.z - lo.z);
    if delta.0 <= 1 || delta.1 <= 1 || delta.2 <= 1 {
        return false;
    }
    with_fields(world, pos, |fields| {
        fields.pos = (lo.x - pos.x + 1, lo.y - pos.y + 1, lo.z - pos.z + 1);
        fields.size = (delta.0 - 1, delta.1 - 1, delta.2 - 1);
    });
    true
}

#[cfg(test)]
mod tests;
