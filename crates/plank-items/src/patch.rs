//! Component patches normalised against the item defaults.
//!
//! A [`ComponentPatch`] is what a stack changes relative to its item's default components
//! (vanilla `DataComponentPatch`): added or replaced values, and removed types. Entries keep
//! insertion order (the wire order); equality is map equality, like vanilla's.
//!
//! * Persistent form: a map keyed by component id; a removed type is `!id` with an empty map
//!   value. Transient types are skipped when encoding and refused when decoding.
//! * Stream form: `VarInt added`, `VarInt removed`, the added `(type id, value)` pairs, the
//!   removed type ids. The delimited variant (creative stacks) wraps each added value in a
//!   `VarInt` length.
//! * [`ComponentPatch::normalise`]: an added value equal to the default is dropped, a removal
//!   of a type the item lacks is dropped (vanilla `PatchedDataComponentMap.applyPatch`).
//!
//! Decoding refuses the types Plank does not model yet (an [`ErrorKind::Unsupported`]
//! error), so callers can keep such stacks verbatim (D19).
//!
//! [`ErrorKind::Unsupported`]: crate::codec::ErrorKind::Unsupported

use crate::codec::{Error, MapReader, Result};
use crate::components::{ComponentType, ComponentValue};
use crate::defaults::ItemDefaults;
use crate::ops::Ops;
use crate::strict;
use crate::wire::{Reader, Wire, Writer};

/// Changes to an item's default components.
#[derive(Debug, Clone, Default)]
pub struct ComponentPatch {
    entries: Vec<(ComponentType, Option<ComponentValue>)>,
}

impl PartialEq for ComponentPatch {
    fn eq(&self, other: &Self) -> bool {
        // One shared value is equal to itself at once: a large one (a box's contents) would
        // be compared in full on every look at an unchanged stack.
        self.entries.len() == other.entries.len()
            && self.entries.iter().all(|(ty, value)| {
                other
                    .entry(*ty)
                    .is_some_and(|theirs| match (value, theirs) {
                        (Some(ours), Some(theirs)) => {
                            ours.is_same_allocation(theirs) || ours == theirs
                        }
                        (None, None) => true,
                        _ => false,
                    })
            })
    }
}

impl ComponentPatch {
    /// The empty patch.
    pub const EMPTY: Self = Self {
        entries: Vec::new(),
    };

    /// An empty patch.
    pub const fn new() -> Self {
        Self::EMPTY
    }

    /// Whether the patch changes nothing.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of entries (added and removed).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// The entry for `ty`: `Some(Some(value))` added, `Some(None)` removed, `None` untouched.
    pub fn entry(&self, ty: ComponentType) -> Option<Option<&ComponentValue>> {
        self.entries
            .iter()
            .find(|(t, _)| *t == ty)
            .map(|(_, v)| v.as_ref())
    }

    /// Every entry in order: `(type, Some(value))` added, `(type, None)` removed.
    pub fn entries(&self) -> impl Iterator<Item = (ComponentType, Option<&ComponentValue>)> {
        self.entries.iter().map(|(t, v)| (*t, v.as_ref()))
    }

    /// The added entries in order.
    pub fn added(&self) -> impl Iterator<Item = (ComponentType, &ComponentValue)> {
        self.entries
            .iter()
            .filter_map(|(t, v)| v.as_ref().map(|v| (*t, v)))
    }

    /// The removed types in order.
    pub fn removed(&self) -> impl Iterator<Item = ComponentType> + '_ {
        self.entries
            .iter()
            .filter(|(_, v)| v.is_none())
            .map(|(t, _)| *t)
    }

    fn put(&mut self, ty: ComponentType, value: Option<ComponentValue>) {
        match self.entries.iter_mut().find(|(t, _)| *t == ty) {
            Some(entry) => entry.1 = value,
            None => self.entries.push((ty, value)),
        }
    }

    /// Adds or replaces a value (not normalised; see [`crate::stack::ItemStack::set`]).
    pub fn set(&mut self, ty: ComponentType, value: ComponentValue) {
        self.put(ty, Some(value));
    }

    /// Marks a type removed.
    pub fn remove(&mut self, ty: ComponentType) {
        self.put(ty, None);
    }

    /// Forgets the entry for `ty` (the default applies again).
    pub fn clear(&mut self, ty: ComponentType) {
        self.entries.retain(|(t, _)| *t != ty);
    }

    /// Drops entries that change nothing relative to `defaults`.
    pub fn normalise(&mut self, defaults: &ItemDefaults) {
        self.entries.retain(|(ty, value)| match value {
            Some(value) => defaults.get(*ty) != Some(value),
            None => defaults.get(*ty).is_some(),
        });
    }

    /// Whether the patch is already normalised against `defaults`.
    pub fn is_normalised(&self, defaults: &ItemDefaults) -> bool {
        self.entries.iter().all(|(ty, value)| match value {
            Some(value) => defaults.get(*ty) != Some(value),
            None => defaults.get(*ty).is_some(),
        })
    }

    // -----------------------------------------------------------------------------------------
    // Persistent codec
    // -----------------------------------------------------------------------------------------

    /// Encodes the persistent form (transient types are skipped).
    pub fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut entries = Vec::with_capacity(self.entries.len());
        for (ty, value) in &self.entries {
            if ty.is_transient() {
                continue;
            }
            match value {
                Some(value) => {
                    let encoded = value.encode(*ty, ops).map_err(|e| e.at(ty))?;
                    entries.push((ty.name().to_owned(), encoded));
                }
                None => entries.push((format!("!{}", ty.name()), ops.create_empty_map())),
            }
        }
        Ok(ops.create_map(entries))
    }

    /// Decodes the persistent form. Types Plank does not model fail as unsupported.
    pub fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        strict::nested(|| Self::decode_nested(ops, value))
    }

    fn decode_nested<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let mut patch = Self::new();
        for (key, value) in r.entries() {
            let (removed, name) = match key.strip_prefix('!') {
                Some(name) => (true, name),
                None => (false, *key),
            };
            let ty = ComponentType::from_name_in_version(name)
                .ok_or_else(|| Error::invalid(format!("no component with type {name}")))?;
            if ty.is_transient() {
                return Err(Error::invalid(format!(
                    "{ty} is not a persistent component"
                )));
            }
            if removed {
                // `Removed.CODEC` is a unit: any map.
                if ops.get_map(value).is_none() {
                    return Err(Error::invalid(format!("{key}: expected an empty map")));
                }
                patch.remove(ty);
                continue;
            }
            if !ty.is_modelled() {
                return Err(Error::unsupported(format!(
                    "component type {ty} is not modelled yet"
                )));
            }
            let decoded = ComponentValue::decode(ty, ops, value).map_err(|e| e.at(ty))?;
            patch.set(ty, decoded);
        }
        Ok(patch)
    }

    // -----------------------------------------------------------------------------------------
    // Stream codecs
    // -----------------------------------------------------------------------------------------

    /// Writes the stream form (`DataComponentPatch.STREAM_CODEC`).
    pub fn write_wire(&self, w: &mut Writer<'_>) -> Result<()> {
        let added = self.added().count();
        w.length(added)?;
        w.length(self.entries.len() - added)?;
        for (ty, value) in self.added() {
            ty.write(w)?;
            value.write_wire(ty, w).map_err(|e| e.at(ty))?;
            w.check_cap()?;
        }
        for ty in self.removed() {
            ty.write(w)?;
        }
        Ok(())
    }

    /// Reads the stream form. Types Plank does not model fail as unsupported.
    pub fn read_wire(r: &mut Reader<'_>) -> Result<Self> {
        strict::nested(|| Self::read_nested(r))
    }

    fn read_nested(r: &mut Reader<'_>) -> Result<Self> {
        let added = r.length()?;
        let removed = r.length()?;
        let mut patch = Self::new();
        for _ in 0..added {
            let ty = ComponentType::read(r)?;
            let value = r
                .nested(|r| ComponentValue::read_wire(ty, r))
                .map_err(|e| e.at(ty))?;
            patch.set(ty, value);
        }
        for _ in 0..removed {
            patch.remove(ComponentType::read(r)?);
        }
        Ok(patch)
    }

    /// Writes the delimited stream form (each added value prefixed with its length).
    pub fn write_delimited(&self, w: &mut Writer<'_>) -> Result<()> {
        let added = self.added().count();
        w.length(added)?;
        w.length(self.entries.len() - added)?;
        for (ty, value) in self.added() {
            ty.write(w)?;
            let mut bytes = Vec::new();
            value.write_wire(ty, &mut Writer::new(&mut bytes))?;
            w.length(bytes.len())?;
            w.bytes(&bytes);
        }
        for ty in self.removed() {
            ty.write(w)?;
        }
        Ok(())
    }

    /// Builds a patch from the structural decode of a delimited patch: every value must decode
    /// with its type's stream codec and consume exactly its bytes.
    pub fn from_delimited(added: &[(i32, &[u8])], removed: &[i32]) -> Result<Self> {
        let mut patch = Self::new();
        for (id, bytes) in added {
            let ty = component_type(*id)?;
            let mut r = Reader::new(bytes);
            let value = r
                .nested(|r| ComponentValue::read_wire(ty, r))
                .map_err(|e| e.at(ty))?;
            if !r.is_empty() {
                return Err(Error::invalid(format!(
                    "{ty}: {} bytes left after the component value",
                    r.remaining().len()
                )));
            }
            patch.set(ty, value);
        }
        for id in removed {
            patch.remove(component_type(*id)?);
        }
        Ok(patch)
    }
}

fn component_type(id: i32) -> Result<ComponentType> {
    u32::try_from(id)
        .ok()
        .and_then(ComponentType::from_raw)
        .ok_or_else(|| Error::invalid(format!("unknown component type id {id}")))
}
