//! Inventory slots, including locked slots that keep an undecodable stack verbatim (D19).
//!
//! Saved containers are lists of stacks with a `Slot` byte (vanilla `ItemStackWithSlot`).
//! Vanilla drops entries it cannot decode and loses them at the next save. Plank keeps them:
//! [`ItemSlot::Locked`] holds the original NBT entry ([`RawStack`]) and is written back
//! unchanged in its slot. The client sees the bare item (id and count) when the id is known,
//! else an empty slot; every action touching a locked slot is refused with a resync (the menu
//! engine's job).

use plank_nbt::{Compound, Tag};

use crate::codec::{Error, Result};
use crate::stack::{ItemId, ItemStack};

/// An undecodable stack kept exactly as it was read.
#[derive(Debug, Clone, PartialEq)]
pub struct RawStack {
    /// The original entry (including `Slot` when it came from a slot list).
    pub nbt: Compound,
    /// The item, when its id is known.
    pub item: Option<ItemId>,
    /// The count as stored (1 when absent or unreadable).
    pub count: i32,
    /// Why the stack could not be decoded (for the once-per-holder log line).
    pub reason: String,
}

impl RawStack {
    /// Keeps `nbt` with the reason it failed to decode.
    pub fn new(nbt: Compound, reason: &Error) -> Self {
        let item = nbt
            .string("id")
            .and_then(locked_item_in_version)
            .filter(|item| !item.is_air());
        let count = nbt.int("count").unwrap_or(1);
        Self {
            nbt,
            item,
            count,
            reason: reason.to_string(),
        }
    }

    /// What the client is shown: the bare item with its count clamped to `1..=99`, or the
    /// empty stack when the item is unknown.
    pub fn client_view(&self) -> ItemStack {
        self.item.map_or(ItemStack::EMPTY, |item| {
            ItemStack::of(item, self.count.clamp(1, 99))
        })
    }
}

/// The item named `name` when the running version knows it: a locked stack holding a name
/// only the other version has shows the empty stack, not an item the client cannot know.
fn locked_item_in_version(name: &str) -> Option<ItemId> {
    let id = plank_types::Identifier::parse(name).ok()?;
    let raw = plank_data::registry::id_in_version("minecraft:item", id.as_str())?;
    ItemId::from_raw(raw)
}

/// One inventory or container slot.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum ItemSlot {
    /// Nothing.
    #[default]
    Empty,
    /// A decoded stack (never empty).
    Stack(ItemStack),
    /// An undecodable stack kept verbatim; the slot counts as occupied.
    Locked(RawStack),
}

impl ItemSlot {
    /// A slot holding `stack` (empty stacks give [`ItemSlot::Empty`]).
    pub fn from_stack(stack: ItemStack) -> Self {
        if stack.is_empty() {
            Self::Empty
        } else {
            Self::Stack(stack)
        }
    }

    /// Whether the slot holds nothing.
    pub const fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    /// Whether the slot is locked.
    pub const fn is_locked(&self) -> bool {
        matches!(self, Self::Locked(_))
    }

    /// The decoded stack, if any.
    pub fn stack(&self) -> Option<&ItemStack> {
        match self {
            Self::Stack(stack) => Some(stack),
            _ => None,
        }
    }

    /// What the client is shown.
    pub fn client_view(&self) -> ItemStack {
        match self {
            Self::Empty => ItemStack::EMPTY,
            Self::Stack(stack) => stack.clone(),
            Self::Locked(raw) => raw.client_view(),
        }
    }

    /// Decodes a saved stack compound (no `Slot`), keeping it locked if it fails.
    pub fn from_nbt(compound: &Compound) -> Self {
        match ItemStack::from_nbt(compound) {
            Ok(stack) => Self::from_stack(stack),
            Err(error) => Self::Locked(RawStack::new(compound.clone(), &error)),
        }
    }

    /// The saved stack compound (no `Slot`); `None` for an empty slot. A locked slot gives its
    /// original compound.
    pub fn to_nbt(&self) -> Result<Option<Compound>> {
        Ok(match self {
            Self::Empty => None,
            Self::Stack(stack) => Some(stack.to_nbt()?),
            Self::Locked(raw) => Some(raw.nbt.clone()),
        })
    }
}

/// Decodes a list of `ItemStackWithSlot` entries into `size` slots. Entries outside the
/// container or without a valid compound are ignored (like vanilla); entries that fail to
/// decode become [`ItemSlot::Locked`] in their slot. Returns the slots and the number of
/// locked entries.
pub fn decode_slot_list(list: &[Tag], size: usize) -> (Vec<ItemSlot>, usize) {
    let mut slots = vec![ItemSlot::Empty; size];
    let mut locked = 0;
    for entry in list {
        let Tag::Compound(compound) = entry else {
            continue;
        };
        // `Slot` is an unsigned byte, default 0.
        let slot = compound
            .byte("Slot")
            .map_or(0, |b| usize::from(b.cast_unsigned()));
        if slot >= size {
            continue;
        }
        let mut stack = compound.clone();
        stack.remove("Slot");
        slots[slot] = match ItemStack::from_nbt(&stack) {
            Ok(decoded) => ItemSlot::from_stack(decoded),
            Err(error) => {
                locked += 1;
                ItemSlot::Locked(RawStack::new(compound.clone(), &error))
            }
        };
    }
    (slots, locked)
}

/// Encodes slots as a list of `ItemStackWithSlot` entries in slot order (`Slot` first, then
/// the stack fields; locked entries verbatim). Empty slots are not written.
pub fn encode_slot_list(slots: &[ItemSlot]) -> Result<Vec<Tag>> {
    let mut list = Vec::new();
    for (index, slot) in slots.iter().enumerate() {
        match slot {
            ItemSlot::Empty => {}
            ItemSlot::Stack(stack) => {
                let byte = u8::try_from(index)
                    .map_err(|_| Error::invalid(format!("slot {index} does not fit a byte")))?;
                let mut entry = Compound::new();
                entry.insert("Slot", Tag::Byte(byte.cast_signed()));
                for (key, value) in stack.to_nbt()?.iter() {
                    entry.insert(key, value.clone());
                }
                list.push(Tag::Compound(entry));
            }
            ItemSlot::Locked(raw) => list.push(Tag::Compound(raw.nbt.clone())),
        }
    }
    Ok(list)
}

/// Equipment slot names of `EntityEquipment` (`equipment` in player data), in vanilla's
/// declaration order.
pub const EQUIPMENT_SLOTS: [&str; 8] = [
    "mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle",
];

/// Decodes an `equipment` compound into one slot per [`EQUIPMENT_SLOTS`] entry. Unknown keys
/// are ignored; stacks that fail to decode are kept locked.
pub fn decode_equipment(compound: &Compound) -> [ItemSlot; 8] {
    std::array::from_fn(|i| match compound.compound(EQUIPMENT_SLOTS[i]) {
        Some(stack) => ItemSlot::from_nbt(stack),
        None => ItemSlot::Empty,
    })
}

/// Encodes equipment slots; empty slots are not written.
pub fn encode_equipment(slots: &[ItemSlot; 8]) -> Result<Compound> {
    let mut out = Compound::new();
    for (name, slot) in EQUIPMENT_SLOTS.iter().zip(slots) {
        if let Some(stack) = slot.to_nbt()? {
            out.insert(*name, Tag::Compound(stack));
        }
    }
    Ok(out)
}
