//! Item stacks: item, count and component patch.
//!
//! * [`ItemId`]: a `minecraft:item` network id.
//! * [`ItemStack`]: item, count (1..=99 when not empty) and a [`ComponentPatch`] normalised
//!   against the item's defaults ([`crate::defaults`]). Components resolve patch first, then
//!   defaults.
//! * [`ItemStackTemplate`]: the stack-like value inside other components (`pot_decorations`,
//!   `sulfur_cube_content`, and in W2-E `container`, `bundle_contents`, `charged_projectiles`,
//!   `use_remainder`): its patch is kept as given, its count is omitted on disk when 1, and a
//!   bare item id is accepted.
//!
//! Disk form (`ItemStack.CODEC`): `{id, count, components}`; `count` is always written,
//! `components` only when the patch is not empty, `air` is refused.

use std::fmt;

use plank_nbt::{Compound, Tag};

use crate::codec::{Codec, Error, MapReader, MapWriter, Result, check_int};
use crate::components::{ComponentType, ComponentValue};
use crate::defaults;
use crate::ops::{NbtOps, Ops};
use crate::patch::ComponentPatch;
use crate::wire::{Reader, Wire, Writer};

// =============================================================================================
// Item ids
// =============================================================================================

/// An item: its `minecraft:item` network id.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct ItemId(u16);

impl ItemId {
    /// `minecraft:air`, the item of the empty stack.
    pub const AIR: Self = Self(0);

    /// The item with network id `id`, if it exists.
    pub fn from_raw(id: u32) -> Option<Self> {
        let registry = crate::registry::registry("minecraft:item")?;
        registry.entry(id)?;
        u16::try_from(id).ok().map(Self)
    }

    /// The item named `name` (`minecraft:` may be omitted).
    pub fn from_name(name: &str) -> Option<Self> {
        let id = plank_types::Identifier::parse(name).ok()?;
        crate::registry::id_of("minecraft:item", id.as_str())
            .and_then(|id| u16::try_from(id).ok())
            .map(Self)
    }

    /// The network id.
    pub const fn raw(self) -> u16 {
        self.0
    }

    /// The identifier, e.g. `minecraft:stone`.
    pub fn name(self) -> &'static str {
        crate::registry::entry_of("minecraft:item", u32::from(self.0)).unwrap_or("minecraft:air")
    }

    /// Whether this is `minecraft:air`.
    pub const fn is_air(self) -> bool {
        self.0 == 0
    }

    /// The item of a raw wire id (`Item.STREAM_CODEC`).
    pub fn from_wire_id(id: i32) -> Result<Self> {
        u32::try_from(id)
            .ok()
            .and_then(Self::from_raw)
            .ok_or_else(|| Error::invalid(format!("unknown item id {id}")))
    }

    /// Reads `Item.STREAM_CODEC`, translating the id when the reader carries a translation.
    pub fn read_wire(r: &mut Reader<'_>) -> Result<Self> {
        let id = u32::try_from(r.var_int()?).map_err(|_| Error::invalid("negative item id"))?;
        let id = match r.translation() {
            Some(translation) => translation.map("minecraft:item", id)?,
            None => id,
        };
        Self::from_raw(id).ok_or_else(|| Error::invalid(format!("unknown item id {id}")))
    }
}

impl fmt::Debug for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// `Item.CODEC`: the identifier; `air` is refused.
impl Codec for ItemId {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        if self.is_air() {
            return Err(Error::invalid("Item must not be minecraft:air"));
        }
        Ok(ops.create_string(self.name()))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let name = ops
            .get_string(value)
            .ok_or_else(|| Error::invalid("expected an item id"))?;
        // The content gate: an item only the other version has is unknown here.
        let id = plank_data::registry::id_in_version("minecraft:item", name)
            .ok_or_else(|| Error::invalid(format!("unknown item {name}")))?;
        let item =
            Self::from_raw(id).ok_or_else(|| Error::invalid(format!("unknown item {name}")))?;
        if item.is_air() {
            return Err(Error::invalid("Item must not be minecraft:air"));
        }
        Ok(item)
    }
}

impl Wire for ItemId {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        let id = match w.translation() {
            Some(translation) => translation.map("minecraft:item", u32::from(self.0))?,
            None => u32::from(self.0),
        };
        w.var_int(id.cast_signed());
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Self::read_wire(r)
    }
}

// =============================================================================================
// Stacks
// =============================================================================================

/// An item stack.
#[derive(Clone, PartialEq)]
pub struct ItemStack {
    item: ItemId,
    count: i32,
    patch: ComponentPatch,
}

impl Default for ItemStack {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl fmt::Debug for ItemStack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("ItemStack(empty)");
        }
        write!(f, "{} {}", self.count, self.item)?;
        if !self.patch.is_empty() {
            write!(f, " {:?}", self.patch)?;
        }
        Ok(())
    }
}

impl ItemStack {
    /// The empty stack.
    pub const EMPTY: Self = Self {
        item: ItemId::AIR,
        count: 0,
        patch: ComponentPatch::EMPTY,
    };

    /// A stack with a patch, normalised against the item's defaults.
    pub fn new(item: ItemId, count: i32, mut patch: ComponentPatch) -> Self {
        if item.is_air() || count <= 0 {
            return Self::EMPTY;
        }
        patch.normalise(defaults::of(item));
        Self { item, count, patch }
    }

    /// A stack with the default components.
    pub fn of(item: ItemId, count: i32) -> Self {
        Self::new(item, count, ComponentPatch::EMPTY)
    }

    /// Whether the stack is empty (air or a count of zero or less).
    pub const fn is_empty(&self) -> bool {
        self.item.is_air() || self.count <= 0
    }

    /// The item (`air` for the empty stack).
    pub const fn item(&self) -> ItemId {
        if self.is_empty() {
            ItemId::AIR
        } else {
            self.item
        }
    }

    /// The count (0 for the empty stack).
    pub const fn count(&self) -> i32 {
        if self.is_empty() { 0 } else { self.count }
    }

    /// Sets the count; zero or less makes the stack empty.
    pub fn set_count(&mut self, count: i32) {
        self.count = count;
        if self.is_empty() {
            *self = Self::EMPTY;
        }
    }

    /// Adds to the count.
    pub fn grow(&mut self, by: i32) {
        self.set_count(self.count.saturating_add(by));
    }

    /// Removes from the count.
    pub fn shrink(&mut self, by: i32) {
        self.set_count(self.count.saturating_sub(by));
    }

    /// Splits off up to `amount` items into a new stack (vanilla `split`).
    #[must_use]
    pub fn split(&mut self, amount: i32) -> Self {
        let taken = amount.min(self.count()).max(0);
        let result = self.copy_with_count(taken);
        self.shrink(taken);
        result
    }

    /// A copy with another count.
    #[must_use]
    pub fn copy_with_count(&self, count: i32) -> Self {
        if self.is_empty() || count <= 0 {
            return Self::EMPTY;
        }
        Self {
            item: self.item,
            count,
            patch: self.patch.clone(),
        }
    }

    /// The patch.
    pub fn patch(&self) -> &ComponentPatch {
        &self.patch
    }

    /// The default components of the item.
    pub fn defaults(&self) -> &'static defaults::ItemDefaults {
        defaults::of(self.item())
    }

    /// The value of a component: the patch's, else the item default's.
    pub fn get(&self, ty: ComponentType) -> Option<&ComponentValue> {
        if self.is_empty() {
            return None;
        }
        match self.patch.entry(ty) {
            Some(value) => value,
            None => self.defaults().get(ty),
        }
    }

    /// Whether the stack has a component.
    pub fn has(&self, ty: ComponentType) -> bool {
        self.get(ty).is_some()
    }

    /// Sets a component (normalised: a value equal to the default clears the entry).
    pub fn set(&mut self, ty: ComponentType, value: ComponentValue) {
        if self.is_empty() {
            return;
        }
        if self.defaults().get(ty) == Some(&value) {
            self.patch.clear(ty);
        } else {
            self.patch.set(ty, value);
        }
    }

    /// Removes a component (normalised: removing one the item lacks clears the entry).
    pub fn remove(&mut self, ty: ComponentType) {
        if self.is_empty() {
            return;
        }
        if self.defaults().get(ty).is_some() {
            self.patch.remove(ty);
        } else {
            self.patch.clear(ty);
        }
    }

    /// `max_stack_size`, 1 when absent.
    pub fn max_stack_size(&self) -> i32 {
        self.get(ComponentType::MAX_STACK_SIZE)
            .and_then(ComponentValue::as_int)
            .unwrap_or(1)
    }

    /// `max_damage`, if the item is damageable.
    pub fn max_damage(&self) -> Option<i32> {
        self.get(ComponentType::MAX_DAMAGE)
            .and_then(ComponentValue::as_int)
    }

    /// `damage`, 0 when absent.
    pub fn damage(&self) -> i32 {
        self.get(ComponentType::DAMAGE)
            .and_then(ComponentValue::as_int)
            .unwrap_or(0)
    }

    /// Whether more than one fits in a slot.
    pub fn is_stackable(&self) -> bool {
        self.max_stack_size() > 1
    }

    /// Same item (vanilla `isSameItem`).
    pub fn is_same_item(&self, other: &Self) -> bool {
        self.item() == other.item()
    }

    /// Same item and equal components (vanilla `isSameItemSameComponents`).
    pub fn is_same_item_same_components(&self, other: &Self) -> bool {
        self.item() == other.item() && (self.is_empty() || self.patch == other.patch)
    }

    /// Vanilla `validateStrict`: a damageable item cannot stack, the stacks inside `container`,
    /// `bundle_contents` and `charged_projectiles` must respect their own max stack sizes (and
    /// a bundle's weight must be computable), and the count must not exceed the max stack size.
    pub fn validate_strict(&self) -> Result<()> {
        if self.is_empty() {
            return Ok(());
        }
        if self.has(ComponentType::MAX_DAMAGE) && self.max_stack_size() > 1 {
            return Err(Error::invalid(
                "Item cannot be both damageable and stackable",
            ));
        }
        crate::components::container::validate_contents(self)?;
        if self.count > self.max_stack_size() {
            return Err(Error::invalid(format!(
                "Item stack with stack size of {} was larger than maximum: {}",
                self.count,
                self.max_stack_size()
            )));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Disk form
    // -----------------------------------------------------------------------------------------

    /// Encodes the stack fields into a record writer (`ItemStack.MAP_CODEC`).
    pub fn encode_fields<O: Ops>(&self, w: &mut MapWriter<'_, O>) -> Result<()> {
        if self.is_empty() {
            return Err(Error::invalid("cannot encode an empty stack"));
        }
        check_int(self.count, 1, 99).map_err(|e| e.at("count"))?;
        w.req("id", &self.item)?;
        w.always("count", &self.count)?;
        if !self.patch.is_empty() {
            w.raw("components", self.patch.encode_with(w)?);
        }
        Ok(())
    }

    /// Decodes the stack fields of a record (`ItemStack.MAP_CODEC`).
    pub fn decode_fields<O: Ops>(r: &MapReader<'_, '_, O>) -> Result<Self> {
        let item: ItemId = r.req("id")?;
        let count: i32 = r.def("count", 1)?;
        check_int(count, 1, 99).map_err(|e| e.at("count"))?;
        let patch = match r.get("components") {
            Some(value) => {
                ComponentPatch::decode(r.ops(), value).map_err(|e| e.at("components"))?
            }
            None => ComponentPatch::EMPTY,
        };
        Ok(Self::new(item, count, patch))
    }

    /// The disk form as an NBT compound (`ItemStack.CODEC`). Fails for the empty stack.
    pub fn to_nbt(&self) -> Result<Compound> {
        match self.encode(&NbtOps)? {
            Tag::Compound(c) => Ok(c),
            _ => Err(Error::invalid("stack did not encode to a compound")),
        }
    }

    /// Reads the disk form.
    pub fn from_nbt(compound: &Compound) -> Result<Self> {
        Self::decode(&NbtOps, &Tag::Compound(compound.clone()))
    }

    /// `ItemStack.OPTIONAL_CODEC`: the empty stack is an empty compound.
    pub fn to_nbt_optional(&self) -> Result<Compound> {
        if self.is_empty() {
            Ok(Compound::new())
        } else {
            self.to_nbt()
        }
    }

    /// Reads `ItemStack.OPTIONAL_CODEC`.
    pub fn from_nbt_optional(compound: &Compound) -> Result<Self> {
        if compound.is_empty() {
            Ok(Self::EMPTY)
        } else {
            Self::from_nbt(compound)
        }
    }
}

impl ComponentPatch {
    fn encode_with<O: Ops>(&self, w: &MapWriter<'_, O>) -> Result<O::Value> {
        self.encode(w.ops())
    }
}

impl Codec for ItemStack {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        self.encode_fields(&mut w)?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        Self::decode_fields(&MapReader::new(ops, value)?)
    }
}

// =============================================================================================
// Templates
// =============================================================================================

/// A stack description inside another component (vanilla `ItemStackTemplate`).
#[derive(Debug, Clone, PartialEq)]
pub struct ItemStackTemplate {
    /// The item (never air).
    pub item: ItemId,
    /// The count (1..=99).
    pub count: i32,
    /// The components, as given (not normalised).
    pub patch: ComponentPatch,
}

impl ItemStackTemplate {
    /// A template of one item with default components.
    pub fn of(item: ItemId) -> Self {
        Self {
            item,
            count: 1,
            patch: ComponentPatch::EMPTY,
        }
    }

    /// The stack this template describes.
    pub fn create(&self) -> ItemStack {
        ItemStack::new(self.item, self.count, self.patch.clone())
    }

    /// The template of a non-empty stack (`ItemStackTemplate.fromNonEmptyStack`); `None` for
    /// an empty one.
    pub fn from_stack(stack: &ItemStack) -> Option<Self> {
        if stack.is_empty() {
            return None;
        }
        Some(Self {
            item: stack.item(),
            count: stack.count(),
            patch: stack.patch().clone(),
        })
    }

    fn check(&self) -> Result<()> {
        if self.item.is_air() || self.count <= 0 {
            return Err(Error::invalid("item stack template must not be empty"));
        }
        Ok(())
    }
}

impl Codec for ItemStackTemplate {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        self.check()?;
        check_int(self.count, 1, 99).map_err(|e| e.at("count"))?;
        let mut w = MapWriter::new(ops);
        w.req("id", &self.item)?;
        w.def("count", &self.count, &1)?;
        if !self.patch.is_empty() {
            w.raw("components", self.patch.encode(ops)?);
        }
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        if ops.get_string(value).is_some() {
            return ItemId::decode(ops, value).map(Self::of);
        }
        let r = MapReader::new(ops, value)?;
        let count: i32 = r.def("count", 1)?;
        check_int(count, 1, 99).map_err(|e| e.at("count"))?;
        let patch = match r.get("components") {
            Some(value) => ComponentPatch::decode(ops, value).map_err(|e| e.at("components"))?,
            None => ComponentPatch::EMPTY,
        };
        Ok(Self {
            item: r.req("id")?,
            count,
            patch,
        })
    }
}

/// `ItemStackTemplate.STREAM_CODEC`: item, count, patch.
impl Wire for ItemStackTemplate {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        self.check()?;
        self.item.write(w)?;
        w.var_int(self.count);
        self.patch.write_wire(w)
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        r.nested(|r| {
            let template = Self {
                item: ItemId::read(r)?,
                count: r.var_int()?,
                patch: ComponentPatch::read_wire(r)?,
            };
            template.check()?;
            Ok(template)
        })
    }
}
