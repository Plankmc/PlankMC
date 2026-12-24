//! Static entities (M10 design D41): item frames, glow item frames, paintings, armor stands,
//! end crystals and leash knots in loaded chunks, decoded from their stored NBT, tracked and
//! paired with their data, never ticked, saved byte for byte. Boats and minecarts left this
//! path for the live vehicle record in M11d (SK-V).
//!
//! A record keeps the stored compound unchanged ([`StaticEntity::raw`], written back as it was
//! read, D9); everything the trackers show is derived from it on demand:
//!
//! * [`StaticEntity::synched_values`]: the synched data values that differ from the class's
//!   defaults (`getNonDefaultValues`), from the saved keys each class reads in
//!   `readAdditionalSaveData`: the common keys (`Glowing`, `Air`, `CustomName`,
//!   `CustomNameVisible`, `Silent`, `NoGravity`, `TicksFrozen`, `HasVisualFire`); a frame's
//!   direction (`Facing`, 3D), item (`Item`, one of it), rotation (`ItemRotation % 8`) and
//!   `Invisible`; a painting's direction (`facing`, 2D) and variant (`variant`, a registry
//!   holder); an armor stand's client flags (`Small` 0x01, `ShowArms` 0x04, `NoBasePlate`
//!   0x08, `Marker` 0x10), poses (`Pose.{Head, Body, LeftArm, RightArm, LeftLeg, RightLeg}`),
//!   health (`Health` clamped to the maximum, the maximum when missing), `Invisible` and
//!   `FallFlying`; an end crystal's beam target (`beam_target`, or the older `BeamTarget`
//!   compound) and bottom (`ShowBottom`, true when missing); a cushion's color (`color`). A
//!   leash knot only has the common keys.
//! * [`StaticEntity::equipment`]: an armor stand's equipment (`equipment.{mainhand, offhand,
//!   feet, legs, chest, head, body, saddle}`, or the older `HandItems`/`ArmorItems` lists) in
//!   slot order, empty slots left out (the pairing's `set_equipment`).
//! * [`StaticEntity::attributes`]: an armor stand's attribute map: its type's supplier, the
//!   saved `attributes`, then its equipment's modifiers (the pairing's `update_attributes` lists
//!   the syncable instances; a plain stand has none, M10 W4 capture).
//! * [`StaticEntity::block_pos`]: the block a frame, painting or leash knot hangs on
//!   (`block_pos`, or the older `TileX`/`TileY`/`TileZ`), which `add_entity` carries instead
//!   of the position; a painting is also tracked at that block's corner
//!   ([`StaticEntity::tracking_pos`]).
//!
//! A teleport (`/tp`: [`StaticEntity::teleport_target`], then [`StaticEntity::write_base`]) is
//! the only change: the new position, rotation, motion and on-ground flag are written over the
//! stored keys in place, the other keys untouched; a block-attached entity moves to the block
//! containing the destination and keeps its offset in its block (`BlockAttachedEntity.setPos`
//! recomputes the position from the block).

use plank_data::entities::{DataDefault, entity_type, entity_type_named};
use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::components::scalar::DyeColor;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::ops::NbtOps;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::{EntityBase, EntityRef, data, nbt};
use crate::attribute::map::AttributeMap;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext};

pub mod armor_stand;
pub mod cushion;
pub mod end_crystal;
pub mod hanging;
pub mod place;

/// A stored, unsimulated entity.
#[derive(Debug, Clone, PartialEq)]
pub struct StaticEntity {
    /// The stored compound, written back unchanged (D9).
    pub raw: Compound,
}

/// The static kinds of D41. Boats and minecarts are live vehicle records (M11d SK-V).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaticKind {
    /// `minecraft:item_frame`.
    ItemFrame,
    /// `minecraft:glow_item_frame`.
    GlowItemFrame,
    /// `minecraft:painting`.
    Painting,
    /// `minecraft:armor_stand`.
    ArmorStand,
    /// `minecraft:end_crystal`.
    EndCrystal,
    /// `minecraft:leash_knot`.
    LeashKnot,
    /// `minecraft:cushion`.
    Cushion,
}

impl StaticKind {
    /// The kind of an entity class (the probe's class name without the package prefix);
    /// `None` for every other class (displays, markers, interactions, mannequins, mobs,
    /// ...).
    pub fn of_class(class: &str) -> Option<Self> {
        Some(match class {
            "decoration.ItemFrame" => Self::ItemFrame,
            "decoration.GlowItemFrame" => Self::GlowItemFrame,
            "decoration.painting.Painting" => Self::Painting,
            "decoration.ArmorStand" => Self::ArmorStand,
            "decoration.LeashFenceKnotEntity" => Self::LeashKnot,
            "boss.enderdragon.EndCrystal" => Self::EndCrystal,
            "decoration.Cushion" => Self::Cushion,
            _ => return None,
        })
    }

    /// The kind of the type with registry id `type_id`.
    pub fn of_type(type_id: i32) -> Option<Self> {
        Self::of_class(entity_type(u16::try_from(type_id).ok()?)?.class)
    }

    /// The kind of the type named `name` (`minecraft:painting`).
    pub fn of_name(name: &str) -> Option<Self> {
        Self::of_class(entity_type_named(name)?.class)
    }

    /// Frames, paintings, leash knots and cushions belong to a block
    /// (`BlockAttachedEntity`).
    pub const fn is_block_attached(self) -> bool {
        matches!(
            self,
            Self::ItemFrame
                | Self::GlowItemFrame
                | Self::Painting
                | Self::LeashKnot
                | Self::Cushion
        )
    }

    /// Item frames and glow item frames.
    pub const fn is_item_frame(self) -> bool {
        matches!(self, Self::ItemFrame | Self::GlowItemFrame)
    }

    /// Frames and armor stands read `Invisible`.
    const fn reads_invisible(self) -> bool {
        matches!(
            self,
            Self::ItemFrame | Self::GlowItemFrame | Self::ArmorStand
        )
    }
}

/// Decodes a stored compound of a static type (D41), `None` for any other type. The record
/// keeps the compound as stored; a block-attached entity without a block (a `/summon`) gets
/// the block containing its position (`BlockAttachedEntity.setPos`).
pub fn decode(stored: &Compound) -> Option<StaticEntity> {
    let kind = StaticKind::of_name(stored.string("id")?)?;
    let mut raw = stored.clone();
    if kind.is_block_attached() && !raw.contains_key("block_pos") && !raw.contains_key("TileX") {
        let pos = raw.numbers("Pos").filter(|p| p.len() == 3)?;
        let block = containing(Vec3::new(pos[0], pos[1], pos[2]));
        raw.insert("block_pos", Tag::IntArray(vec![block.x, block.y, block.z]));
    }
    Some(StaticEntity { raw })
}

/// One synched value derived from the saved keys, by serializer kind.
#[derive(Debug, Clone, PartialEq)]
pub enum StaticValue {
    /// `byte`.
    Byte(u8),
    /// `int`.
    Int(i32),
    /// `float`.
    Float(f32),
    /// `boolean`.
    Boolean(bool),
    /// `string`.
    String(String),
    /// `component`: the stored text component.
    Component(Tag),
    /// `optional_component`: the stored text component (present).
    OptionalComponent(Tag),
    /// `item_stack`.
    Item(ItemStack),
    /// `rotations`: three angles in degrees.
    Rotations([f32; 3]),
    /// `optional_block_pos`.
    OptionalBlockPos(Option<BlockPos>),
    /// `optional_block_state`: a block state id.
    OptionalBlockState(Option<u16>),
    /// `direction`: the 3D data value (down, up, north, south, west, east).
    Direction(i32),
    /// `painting_variant`: the variant's `minecraft:painting_variant` registry id.
    PaintingVariant(i32),
    /// `dye_color`: the color's id (white 0 to black 15).
    DyeColor(i32),
}

/// The armor stand's pose keys and their synched accessors, in index order.
const POSES: [(&str, &str); 6] = [
    ("Head", "DATA_HEAD_POSE"),
    ("Body", "DATA_BODY_POSE"),
    ("LeftArm", "DATA_LEFT_ARM_POSE"),
    ("RightArm", "DATA_RIGHT_ARM_POSE"),
    ("LeftLeg", "DATA_LEFT_LEG_POSE"),
    ("RightLeg", "DATA_RIGHT_LEG_POSE"),
];

/// The equipment slots in `EquipmentSlot.values()` order with their `equipment` keys.
const EQUIPMENT: [(EquipmentSlot, &str); 8] = [
    (EquipmentSlot::Mainhand, "mainhand"),
    (EquipmentSlot::Offhand, "offhand"),
    (EquipmentSlot::Feet, "feet"),
    (EquipmentSlot::Legs, "legs"),
    (EquipmentSlot::Chest, "chest"),
    (EquipmentSlot::Head, "head"),
    (EquipmentSlot::Body, "body"),
    (EquipmentSlot::Saddle, "saddle"),
];

/// How far a frame's centre sits from its block's centre, against its facing.
const FRAME_DEPTH_OFFSET: f64 = 0.46875;

/// `Direction.from2DDataValue(v).get3DDataValue()` (south, west, north, east).
pub const fn direction_2d_to_3d(value: i32) -> i32 {
    match value.rem_euclid(4) {
        0 => 3,
        1 => 4,
        2 => 2,
        _ => 5,
    }
}

/// The serialized name of a 3D direction value.
const fn direction_name(value: i32) -> &'static str {
    match value {
        0 => "down",
        1 => "up",
        2 => "north",
        3 => "south",
        4 => "west",
        _ => "east",
    }
}

/// `BlockPos.containing`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Java's Mth.floor"
)]
fn containing(pos: Vec3) -> BlockPos {
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// The registry id of a painting variant name (`minecraft:` optional).
fn painting_variant_id(name: &str) -> Option<i32> {
    let full = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    let id = plank_types::Identifier::parse(&full).ok()?;
    let id = plank_data::registry::id_in_version("minecraft:painting_variant", id.as_str())?;
    i32::try_from(id).ok()
}

/// The id of the dye color named `name`.
fn dye_color_id(name: &str) -> Option<i32> {
    let index = DyeColor::ALL
        .iter()
        .position(|color| color.name() == name)?;
    i32::try_from(index).ok()
}

/// Whether `value` equals the slot's definition value (`isSetToDefault`).
fn is_default(value: &StaticValue, default: &DataDefault) -> bool {
    match (value, default) {
        (StaticValue::Byte(v), DataDefault::Byte(d)) => v.cast_signed() == *d,
        (StaticValue::Int(v), DataDefault::Int(d)) => v == d,
        (StaticValue::Float(v), DataDefault::Float(d)) => v.to_bits() == d.to_bits(),
        (StaticValue::Boolean(v), DataDefault::Bool(d)) => v == d,
        (StaticValue::String(v), DataDefault::Name(d)) => v == d,
        (StaticValue::Rotations(v), DataDefault::Vec3(d)) => {
            v.iter().zip(d).all(|(a, b)| a.to_bits() == b.to_bits())
        }
        (StaticValue::Item(stack), DataDefault::Item(_, 0)) => stack.is_empty(),
        (StaticValue::OptionalBlockPos(None) | StaticValue::OptionalBlockState(None), _) => {
            matches!(default, DataDefault::Absent)
        }
        (StaticValue::OptionalBlockPos(Some(pos)), DataDefault::BlockPos(d)) => {
            [pos.x, pos.y, pos.z] == *d
        }
        (StaticValue::Direction(v), DataDefault::Name(d)) => direction_name(*v) == *d,
        (StaticValue::PaintingVariant(v), DataDefault::Name(d)) => {
            painting_variant_id(d) == Some(*v)
        }
        (StaticValue::DyeColor(v), DataDefault::Name(d)) => dye_color_id(d) == Some(*v),
        (StaticValue::Component(Tag::String(text)), DataDefault::Text(d)) => text == d,
        _ => false,
    }
}

/// A stored text component, if the tag is one (a string, a compound or a list).
pub(crate) fn component(tag: &Tag) -> Option<Tag> {
    matches!(tag, Tag::String(_) | Tag::Compound(_) | Tag::List(_)).then(|| tag.clone())
}

/// A stored block state, read by `BlockState.CODEC` (a name string or an `{id, properties}`
/// compound; Paper ignores a `{Name, Properties}` compound, M10 W4 capture, as for falling
/// blocks).
pub(crate) fn block_state(tag: &Tag) -> Option<u16> {
    nbt::read_state_tag(tag)
}

/// A stored block position: an int array of three or an `{X, Y, Z}` compound.
fn block_pos_tag(tag: &Tag) -> Option<BlockPos> {
    match tag {
        Tag::IntArray(values) if values.len() == 3 => {
            Some(BlockPos::new(values[0], values[1], values[2]))
        }
        Tag::Compound(compound) => Some(BlockPos::new(
            compound.int("X")?,
            compound.int("Y")?,
            compound.int("Z")?,
        )),
        _ => None,
    }
}

/// A stored stack (`ItemStack.CODEC`), the empty stack when absent or unreadable.
fn stack(tag: Option<&Tag>) -> ItemStack {
    tag.and_then(Tag::as_compound)
        .and_then(|compound| ItemStack::from_nbt(compound).ok())
        .unwrap_or_default()
}

fn doubles(v: Vec3) -> Tag {
    Tag::List(vec![Tag::Double(v.x), Tag::Double(v.y), Tag::Double(v.z)])
}

impl StaticEntity {
    /// The stored type name.
    pub fn type_name(&self) -> Option<&str> {
        self.raw.string("id")
    }

    /// The kind of the stored type.
    pub fn kind(&self) -> Option<StaticKind> {
        StaticKind::of_name(self.type_name()?)
    }

    fn flag(&self, key: &str) -> bool {
        self.raw.boolean(key).unwrap_or(false)
    }

    /// The block a frame, painting or leash knot hangs on (`block_pos`, or the older
    /// `TileX`/`TileY`/`TileZ`); `None` for other kinds or when missing.
    pub fn block_pos(&self) -> Option<BlockPos> {
        if !self.kind()?.is_block_attached() {
            return None;
        }
        if let Some(pos) = self.raw.get("block_pos").and_then(block_pos_tag) {
            return Some(pos);
        }
        Some(BlockPos::new(
            self.raw.int("TileX")?,
            self.raw.int("TileY")?,
            self.raw.int("TileZ")?,
        ))
    }

    /// The position the tracker follows (`trackingPosition`), `pos` for an entity that does
    /// not hang on a block. A hanging entity's follows its block (M10 W4 capture): a
    /// painting's is the block's corner (its position syncs carry the block), a frame's the
    /// block's centre moved 0.46875 against its facing, a leash knot's the block's centre
    /// 0.375 up.
    pub fn tracking_pos(&self, pos: Vec3) -> Vec3 {
        let (Some(kind), Some(block)) = (self.kind(), self.block_pos()) else {
            return pos;
        };
        if kind == StaticKind::Painting {
            return Vec3::new(f64::from(block.x), f64::from(block.y), f64::from(block.z));
        }
        self.hanging_pos(block).unwrap_or(pos)
    }

    /// The position of a frame or leash knot hanging on `block` (`recalculateBoundingBox`):
    /// a frame's block centre moved 0.46875 against its facing, a knot's block centre 0.375
    /// up; `None` for other kinds (a painting's depends on its variant's size).
    fn hanging_pos(&self, block: BlockPos) -> Option<Vec3> {
        let corner = Vec3::new(f64::from(block.x), f64::from(block.y), f64::from(block.z));
        match self.kind()? {
            StaticKind::ItemFrame | StaticKind::GlowItemFrame => {
                let (nx, ny, nz) = match self.direction().unwrap_or(0) {
                    0 => (0.0, -1.0, 0.0),
                    1 => (0.0, 1.0, 0.0),
                    2 => (0.0, 0.0, -1.0),
                    3 => (0.0, 0.0, 1.0),
                    4 => (-1.0, 0.0, 0.0),
                    _ => (1.0, 0.0, 0.0),
                };
                Some(Vec3::new(
                    corner.x + 0.5 - nx * FRAME_DEPTH_OFFSET,
                    corner.y + 0.5 - ny * FRAME_DEPTH_OFFSET,
                    corner.z + 0.5 - nz * FRAME_DEPTH_OFFSET,
                ))
            }
            StaticKind::LeashKnot => {
                Some(Vec3::new(corner.x + 0.5, corner.y + 0.375, corner.z + 0.5))
            }
            _ => None,
        }
    }

    /// The facing of a frame (`Facing`, 3D) or painting (`facing`, 2D) as a 3D value.
    fn direction(&self) -> Option<i32> {
        match self.kind()? {
            StaticKind::ItemFrame | StaticKind::GlowItemFrame => {
                Some(self.raw.int("Facing").unwrap_or(0).rem_euclid(6))
            }
            StaticKind::Painting => Some(self.raw.int("facing").map_or(3, direction_2d_to_3d)),
            _ => None,
        }
    }

    /// The rotation `(yaw, pitch)` of a record whose stored rotation is `yaw` and `pitch`: a
    /// frame's or painting's follows its direction (`setDirection`: a sideways facing's 2D
    /// value × 90 degrees; a frame facing up looks at −90, down at 90), every other kind keeps
    /// its own.
    pub fn rotation(&self, yaw: f32, pitch: f32) -> (f32, f32) {
        let sideways = |direction: i32| match direction {
            4 => 90.0,
            2 => 180.0,
            5 => 270.0,
            _ => 0.0,
        };
        match (self.kind(), self.direction()) {
            (Some(StaticKind::ItemFrame | StaticKind::GlowItemFrame), Some(0)) => (0.0, 90.0),
            (Some(StaticKind::ItemFrame | StaticKind::GlowItemFrame), Some(1)) => (0.0, -90.0),
            (Some(_), Some(direction)) => (sideways(direction), 0.0),
            _ => (yaw, pitch),
        }
    }

    /// The `add_entity` data (`getAddEntityPacket`): a frame's or painting's direction as a
    /// 3D value, 0 otherwise.
    pub fn spawn_data(&self) -> i32 {
        self.direction().unwrap_or(0)
    }

    /// An armor stand's attribute map (`LivingEntity.attributes`): the type's default
    /// supplier, the saved `attributes`, then the equipment's modifiers; `None` for a
    /// non-living type.
    pub fn attributes(&self, type_id: i32) -> Option<AttributeMap> {
        let supplier = entity_type(u16::try_from(type_id).ok()?)?.attributes?;
        let mut map = AttributeMap::with_supplier(supplier);
        map.load(&self.raw);
        for (slot, stack) in self.equipment() {
            crate::attribute::equipment::apply_change(
                &mut map,
                slot,
                &ItemStack::default(),
                &stack,
            );
        }
        Some(map)
    }

    /// An armor stand's equipment in `EquipmentSlot` order, empty slots left out (other kinds
    /// have none).
    pub fn equipment(&self) -> Vec<(EquipmentSlot, ItemStack)> {
        if self.kind() != Some(StaticKind::ArmorStand) {
            return Vec::new();
        }
        let mut out: Vec<(EquipmentSlot, ItemStack)> = Vec::new();
        if let Some(equipment) = self.raw.compound("equipment") {
            for (slot, key) in EQUIPMENT {
                out.push((slot, stack(equipment.get(key))));
            }
        } else {
            // The older lists: hands (main, off) and armor (feet, legs, chest, head).
            let hands = self.raw.list("HandItems").unwrap_or(&[]);
            let armor = self.raw.list("ArmorItems").unwrap_or(&[]);
            out.push((EquipmentSlot::Mainhand, stack(hands.first())));
            out.push((EquipmentSlot::Offhand, stack(hands.get(1))));
            for (i, slot) in [
                EquipmentSlot::Feet,
                EquipmentSlot::Legs,
                EquipmentSlot::Chest,
                EquipmentSlot::Head,
            ]
            .into_iter()
            .enumerate()
            {
                out.push((slot, stack(armor.get(i))));
            }
        }
        out.retain(|(_, stack)| !stack.is_empty());
        out
    }

    /// The synched values derived from the saved keys, by accessor name (defaults included).
    fn named_values(&self, type_id: i32) -> Vec<(&'static str, StaticValue)> {
        let Some(kind) = self.kind() else {
            return Vec::new();
        };
        let raw = &self.raw;
        let mut out = common_values(raw, kind.reads_invisible(), kind == StaticKind::ArmorStand);
        if let Some(direction) = self.direction() {
            out.push(("DATA_DIRECTION", StaticValue::Direction(direction)));
        }
        match kind {
            StaticKind::ItemFrame | StaticKind::GlowItemFrame => {
                let item = stack(raw.get("Item"));
                let item = if item.is_empty() {
                    item
                } else {
                    item.copy_with_count(1)
                };
                out.push(("DATA_ITEM", StaticValue::Item(item)));
                let rotation = i32::from(raw.byte("ItemRotation").unwrap_or(0)) % 8;
                out.push(("DATA_ROTATION", StaticValue::Int(rotation)));
            }
            StaticKind::Painting => {
                if let Some(id) = raw.string("variant").and_then(painting_variant_id) {
                    out.push(("DATA_PAINTING_VARIANT_ID", StaticValue::PaintingVariant(id)));
                }
            }
            StaticKind::ArmorStand => self.armor_stand_values(type_id, &mut out),
            StaticKind::EndCrystal => {
                let target = raw
                    .get("beam_target")
                    .or_else(|| raw.get("BeamTarget"))
                    .and_then(block_pos_tag);
                out.push(("DATA_BEAM_TARGET", StaticValue::OptionalBlockPos(target)));
                out.push((
                    "DATA_SHOW_BOTTOM",
                    StaticValue::Boolean(raw.boolean("ShowBottom").unwrap_or(true)),
                ));
            }
            StaticKind::Cushion => {
                let id = dye_color_id(cushion::color(self).name()).unwrap_or(0);
                out.push(("DATA_COLOR", StaticValue::DyeColor(id)));
            }
            StaticKind::LeashKnot => {}
        }
        out
    }

    fn armor_stand_values(&self, type_id: i32, out: &mut Vec<(&'static str, StaticValue)>) {
        let raw = &self.raw;
        let max_health = self
            .attributes(type_id)
            .map_or(20.0, |map| map.value("minecraft:max_health"));
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla's getMaxHealth is a float"
        )]
        let max_health = (max_health as f32).max(0.0);
        let health = raw.float("Health").unwrap_or(max_health);
        out.push((
            "DATA_HEALTH_ID",
            StaticValue::Float(health.clamp(0.0, max_health)),
        ));
        let mut flags = 0_u8;
        for (key, bit) in [
            ("Small", 0x01),
            ("ShowArms", 0x04),
            ("NoBasePlate", 0x08),
            ("Marker", 0x10),
        ] {
            if self.flag(key) {
                flags |= bit;
            }
        }
        out.push(("DATA_CLIENT_FLAGS", StaticValue::Byte(flags)));
        let pose = raw.compound("Pose");
        for (key, accessor) in POSES {
            let angles = pose.and_then(|p| p.numbers(key)).filter(|v| v.len() == 3);
            if let Some(angles) = angles {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "the pose is stored as floats"
                )]
                let angles = [angles[0] as f32, angles[1] as f32, angles[2] as f32];
                out.push((accessor, StaticValue::Rotations(angles)));
            }
        }
    }

    /// The synched values of the record of type `type_id` that differ from the class's
    /// defaults, in index order (the pairing's `set_entity_data`, `getNonDefaultValues`).
    /// Values whose accessor the type's layout lacks are left out.
    pub fn synched_values(&self, type_id: i32) -> Vec<(u8, StaticValue)> {
        filter_defaults(self.named_values(type_id), type_id)
    }

    /// Where a teleport to `target` puts the record whose position is `current`: the target
    /// itself, or, for a block-attached entity, the block containing the target (a frame or
    /// knot at its place on that block, a painting with its offset in its block kept). A
    /// cushion goes to the target itself and its block follows.
    /// Returns the position and the new block (block-attached entities only).
    pub fn teleport_target(&self, current: Vec3, target: Vec3) -> (Vec3, Option<BlockPos>) {
        let Some(old) = self.block_pos() else {
            return (target, None);
        };
        let new = containing(target);
        if self.kind() == Some(StaticKind::Cushion) {
            return (target, Some(new));
        }
        let pos = self.hanging_pos(new).unwrap_or_else(|| {
            Vec3::new(
                current.x + f64::from(new.x - old.x),
                current.y + f64::from(new.y - old.y),
                current.z + f64::from(new.z - old.z),
            )
        });
        (pos, Some(new))
    }

    /// Writes the base's position, rotation, motion and on-ground flag over the stored keys
    /// (and `block`, in the form the record stores its block in), after a teleport.
    pub fn write_base(&mut self, base: &EntityBase, block: Option<BlockPos>) {
        let raw = &mut self.raw;
        raw.insert("Pos", doubles(base.pos));
        raw.insert("Motion", doubles(base.motion));
        raw.insert(
            "Rotation",
            Tag::List(vec![Tag::Float(base.yaw), Tag::Float(base.pitch)]),
        );
        raw.insert("OnGround", Tag::Byte(i8::from(base.on_ground)));
        if let Some(block) = block {
            self.set_block_pos(block);
        }
    }

    /// The stored position becomes `pos` and, for a hanging record with a `block`, the block
    /// follows it (`BlockAttachedEntity.setPos` recalculates the bounding box): what a summon
    /// needs after loading at the origin and snapping to the command position.
    pub fn snap_to(&mut self, pos: Vec3, block: Option<BlockPos>) {
        self.raw.insert("Pos", doubles(pos));
        if let Some(block) = block {
            self.set_block_pos(block);
        }
    }

    /// The hanging block, in the form the record stores it (`block_pos`, or the older
    /// `TileX`/`TileY`/`TileZ`).
    fn set_block_pos(&mut self, block: BlockPos) {
        if self.raw.contains_key("TileX") && !self.raw.contains_key("block_pos") {
            self.raw.insert("TileX", Tag::Int(block.x));
            self.raw.insert("TileY", Tag::Int(block.y));
            self.raw.insert("TileZ", Tag::Int(block.z));
        } else {
            self.raw
                .insert("block_pos", Tag::IntArray(vec![block.x, block.y, block.z]));
        }
    }
}

impl StaticEntity {
    /// An item frame's stored item (`Item`), the empty stack when absent.
    pub fn frame_item(&self) -> ItemStack {
        stack(self.raw.get("Item"))
    }

    /// Stores `item` in a frame (`setItem`: one of it, nothing for the empty stack).
    pub fn set_frame_item(&mut self, item: &ItemStack) {
        if item.is_empty() {
            self.raw.remove("Item");
            return;
        }
        match item.copy_with_count(1).to_nbt() {
            Ok(compound) => {
                self.raw.insert("Item", compound);
            }
            Err(_) => {
                self.raw.remove("Item");
            }
        }
    }

    /// A frame's item rotation (`ItemRotation`, 0 to 7).
    pub fn item_rotation(&self) -> i32 {
        i32::from(self.raw.byte("ItemRotation").unwrap_or(0)).rem_euclid(8)
    }

    /// Sets a frame's item rotation (`rotation % 8`).
    pub fn set_item_rotation(&mut self, rotation: i32) {
        #[allow(clippy::cast_possible_truncation, reason = "0 to 7")]
        self.raw
            .insert("ItemRotation", Tag::Byte(rotation.rem_euclid(8) as i8));
    }

    /// A frame's `Fixed` flag.
    pub fn is_fixed(&self) -> bool {
        self.flag("Fixed")
    }

    /// A frame's or armor stand's `Invisible` flag.
    pub fn is_invisible(&self) -> bool {
        self.flag("Invisible")
    }

    /// A frame's `ItemDropChance` (1 by default).
    pub fn item_drop_chance(&self) -> f32 {
        self.raw.float("ItemDropChance").unwrap_or(1.0)
    }

    /// A painting's variant id and size in blocks (`width`, `height`); the registry's first
    /// variant when the key is missing or unknown (`VariantUtils.getAny`).
    pub fn painting_size(&self) -> (i32, i32) {
        let id = self
            .raw
            .string("variant")
            .and_then(painting_variant_id)
            .unwrap_or(0);
        painting_variant_size(id)
    }

    /// The facing of a frame or painting as a 3D direction value (`None` for other kinds).
    pub fn facing(&self) -> Option<i32> {
        self.direction()
    }

    /// The bounding box of the record: a frame's or painting's from its block, facing and
    /// size (`recalculateBoundingBox`), an armor stand's from its flags (a marker has none), any
    /// other kind's from the base's size.
    pub fn bounding_box(&self, base: &EntityBase) -> Aabb {
        hanging::Spec::of(self).map_or_else(|| base.bounding_box(), |spec| spec.bounding_box())
    }

    /// Every synched value derived from the record, the defaults included, by index (the
    /// tracker compares them with the last update's to send a reverted value).
    pub fn all_values(&self, type_id: i32) -> Vec<(u8, StaticValue)> {
        let mut out: Vec<(u8, StaticValue)> = self
            .named_values(type_id)
            .into_iter()
            .filter_map(|(name, value)| Some((data::index(type_id, name)?, value)))
            .collect();
        out.sort_by_key(|(index, _)| *index);
        out
    }
}

/// The size in blocks of the painting variant with registry id `id`, `(1, 1)` when unknown.
pub fn painting_variant_size(id: i32) -> (i32, i32) {
    static SIZES: plank_data::game_data::PerVersion<Vec<(i32, i32)>> =
        plank_data::game_data::PerVersion::new();
    let sizes = SIZES.get_or_init(|| {
        plank_data::registry::registry_data("minecraft:painting_variant")
            .unwrap_or(&[])
            .iter()
            .map(|(_, json)| {
                let value: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
                let read = |key: &str| {
                    value
                        .get(key)
                        .and_then(serde_json::Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                        .unwrap_or(1)
                };
                (read("width"), read("height"))
            })
            .collect()
    });
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    usize::try_from(id)
        .ok()
        .and_then(|i| sizes.get(i).copied())
        .unwrap_or((1, 1))
}

/// The tick of a static entity: frames, paintings and cushions check their survival, armor
/// stands burn and fall, an end crystal puts fire in its block in the end; the others never
/// tick.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let kind = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(super::EntityKind::Static(stored)) => stored.kind(),
        _ => None,
    };
    match kind {
        Some(StaticKind::ItemFrame | StaticKind::GlowItemFrame | StaticKind::Painting) => {
            hanging::tick(world, id);
        }
        Some(StaticKind::ArmorStand) => armor_stand::tick(world, id),
        Some(StaticKind::Cushion) => cushion::tick(world, id),
        Some(StaticKind::EndCrystal) => end_crystal::tick(world, id),
        _ => {}
    }
}

/// `hurtServer` of a static entity: frames, paintings, leash knots, armor stands and cushions
/// apply their rules, an end crystal its own ([`end_crystal::hurt`], which also tells the end
/// fight).
pub fn hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &crate::living::damage::DamageSource,
) -> bool {
    let kind = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(super::EntityKind::Static(stored)) => stored.kind(),
        _ => None,
    };
    match kind {
        Some(StaticKind::ItemFrame | StaticKind::GlowItemFrame | StaticKind::Painting) => {
            hanging::hurt(world, id, source)
        }
        Some(StaticKind::LeashKnot) => hanging::block_attached_hurt(world, id, source, untie_knot),
        Some(StaticKind::ArmorStand) => armor_stand::hurt(world, id, source),
        Some(StaticKind::Cushion) => cushion::hurt(world, id, source),
        Some(StaticKind::EndCrystal) => end_crystal::hurt(world, id, source),
        _ => false,
    }
}

/// `LeashFenceKnotEntity.dropItem`: a broken knot leaves no item, only the sound.
fn untie_knot(world: &mut dyn BlockWorld, snapshot: &super::Entity, _: Option<EntityRef>) {
    play_sound(
        world,
        snapshot.base.pos,
        "minecraft:item.lead.untied",
        SoundSource::Neutral,
        1.0,
        1.0,
    );
}

/// A sound at `pos` heard by everyone in range (`Level.playSound(null, ...)`).
pub(crate) fn play_sound(
    world: &mut dyn BlockWorld,
    pos: Vec3,
    name: &str,
    source: SoundSource,
    volume: f32,
    pitch: f32,
) {
    if let Some(sound) = crate::blocks::sign::sound_id(name) {
        world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::Sound {
                sound,
                source,
                pos,
                volume,
                pitch,
                except: None,
            });
    }
}

/// Posts a game event at `pos`, caused by `source`.
pub(crate) fn post_event(
    world: &mut dyn BlockWorld,
    event: GameEvent,
    pos: Vec3,
    source: Option<EntityRef>,
) {
    let context = source.map_or_else(GameEventContext::default, GameEventContext::of);
    world.post_game_event(event, pos, &context);
}

/// `Entity.kill`: the entity is removed with the reason `Killed`, then the game is told it
/// died (`ENTITY_DIE` at its position, `by` or the entity itself as the source).
pub(crate) fn kill_entity(world: &mut dyn BlockWorld, id: i32, by: Option<EntityRef>) {
    let Some(pos) = world.context_ref().entities.get(id).map(|e| e.base.pos) else {
        return;
    };
    crate::entity::remove_entity(world, id, crate::entity::RemovalReason::Killed);
    post_event(
        world,
        GameEvent::ENTITY_DIE,
        pos,
        by.or(Some(EntityRef::Stored(id))),
    );
}

/// The block id of air, the `Blocks.AIR` of `updateNeighbourForOutputSignal`.
pub(crate) fn air_block() -> u32 {
    crate::world::block_id(plank_data::blocks::default_state("minecraft:air").unwrap_or(0))
}

/// Converts a stored `CustomName` into the item's `custom_name` component.
pub(crate) fn name_for_item(raw: &Compound) -> Option<ComponentValue> {
    let tag = raw.get("CustomName")?;
    ComponentValue::decode(ComponentType::CUSTOM_NAME, &NbtOps, tag).ok()
}

/// A new stack of the item `name` named like the stored entity.
pub(crate) fn item_named_like(name: &str, raw: &Compound) -> Option<ItemStack> {
    let mut item = ItemStack::of(plank_items::ItemId::from_name(name)?, 1);
    if let Some(value) = name_for_item(raw) {
        item.set(ComponentType::CUSTOM_NAME, value);
    }
    Some(item)
}

/// The facts of the player `id` in the world's snapshot.
pub(crate) fn player_facts(world: &dyn BlockWorld, id: i32) -> Option<crate::world::PlayerFacts> {
    world.players().iter().find(|p| p.entity_id == id).copied()
}

/// Whether `entity` is a creative player (`Abilities.instabuild`, `hasInfiniteMaterials`).
pub(crate) fn is_creative_player(world: &dyn BlockWorld, entity: Option<EntityRef>) -> bool {
    match entity {
        Some(EntityRef::Player(id)) => player_facts(world, id)
            .is_some_and(|facts| facts.game_mode == plank_types::GameMode::Creative),
        _ => false,
    }
}

/// The synched values every entity derives from `Entity.load`'s common keys, by accessor name
/// (defaults included): `reads_invisible` when the kind's `Invisible` key sets the shared
/// flag, `fall_flying` when it reads `FallFlying` (an armor stand).
pub(crate) fn common_values(
    raw: &Compound,
    reads_invisible: bool,
    fall_flying: bool,
) -> Vec<(&'static str, StaticValue)> {
    let flag = |key: &str| raw.boolean(key).unwrap_or(false);
    let mut out: Vec<(&'static str, StaticValue)> = Vec::new();
    // `Entity.load`.
    let mut shared = 0_u8;
    if flag("HasVisualFire") {
        shared |= 0x01;
    }
    if reads_invisible && flag("Invisible") {
        shared |= 0x20;
    }
    if flag("Glowing") {
        shared |= 0x40;
    }
    if fall_flying && flag("FallFlying") {
        shared |= 0x80;
    }
    out.push(("DATA_SHARED_FLAGS_ID", StaticValue::Byte(shared)));
    if let Some(air) = raw.short("Air") {
        out.push(("DATA_AIR_SUPPLY_ID", StaticValue::Int(i32::from(air))));
    }
    if let Some(name) = raw.get("CustomName").and_then(component) {
        out.push(("DATA_CUSTOM_NAME", StaticValue::OptionalComponent(name)));
    }
    out.push((
        "DATA_CUSTOM_NAME_VISIBLE",
        StaticValue::Boolean(flag("CustomNameVisible")),
    ));
    out.push(("DATA_SILENT", StaticValue::Boolean(flag("Silent"))));
    out.push(("DATA_NO_GRAVITY", StaticValue::Boolean(flag("NoGravity"))));
    out.push((
        "DATA_TICKS_FROZEN",
        StaticValue::Int(raw.int("TicksFrozen").unwrap_or(0)),
    ));
    out
}

/// Every value whose accessor the type's layout has, by index, defaults included:
/// values whose accessor the type lacks are left out. The tracker diffs these against
/// the last update so a field cleared back to its default still goes out (vanilla's
/// `packDirty` sends a changed value even when it equals the default).
pub fn indexed_values(
    values: Vec<(&'static str, StaticValue)>,
    type_id: i32,
) -> Vec<(u8, StaticValue)> {
    let mut out: Vec<(u8, StaticValue)> = values
        .into_iter()
        .filter_map(|(name, value)| {
            let index = data::index(type_id, name)?;
            data::slot(type_id, index)?;
            Some((index, value))
        })
        .collect();
    out.sort_by_key(|(index, _)| *index);
    out
}

/// The values of type `type_id` that differ from its slots' defaults, in index order (the
/// pairing's `set_entity_data`, `getNonDefaultValues`): values whose accessor the type's
/// layout lacks are left out.
pub(crate) fn filter_defaults(
    values: Vec<(&'static str, StaticValue)>,
    type_id: i32,
) -> Vec<(u8, StaticValue)> {
    let mut out: Vec<(u8, StaticValue)> = values
        .into_iter()
        .filter_map(|(name, value)| {
            let index = data::index(type_id, name)?;
            let slot = data::slot(type_id, index)?;
            (!is_default(&value, &slot.default)).then_some((index, value))
        })
        .collect();
    out.sort_by_key(|(index, _)| *index);
    out
}

#[cfg(test)]
mod rules_tests;
#[cfg(test)]
mod tests;
