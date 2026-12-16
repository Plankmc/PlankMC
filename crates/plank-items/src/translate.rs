//! Translating encoded stacks between game versions (ADR 0030).
//!
//! A stack is item id, count and a component patch; every registry id inside it is written by
//! its stream codec. [`IdTranslation`] is threaded through the [`Reader`] and [`Writer`] used
//! here, so the item id, the component type ids and every registry reference inside a component
//! value (enchantments, effects, potions, sounds, entity types, block holders, banner patterns,
//! trims, instruments, jukebox songs, nested stacks, ...) are translated by name without a
//! per-component match.
//!
//! `plank-protocol` cannot depend on this crate, so it calls these functions through a hook it
//! owns (see its stack translation table).

use plank_data::game_version::GameVersion;

use crate::codec::{Error, Result};
use crate::components::{ComponentType, ComponentValue};
use crate::patch::ComponentPatch;
use crate::registry::IdTranslation;
use crate::stack::ItemId;
use crate::wire::{Reader, Wire, Writer};

/// The version whose tables are compiled in as canonical.
#[allow(
    clippy::expect_used,
    reason = "the generated version name is always a supported release"
)]
fn canonical() -> GameVersion {
    GameVersion::parse(plank_data::version::NAME)
        .expect("the compiled-in version name is a supported release")
}

/// Reads every remaining byte of `bytes` with a reader translating `from` to canonical.
fn read_canonical<T>(
    bytes: &[u8],
    from: GameVersion,
    read: impl FnOnce(&mut Reader<'_>) -> Result<T>,
) -> Result<T> {
    let mut r = Reader::with_translation(bytes, IdTranslation::new(from, canonical()));
    let value = read(&mut r)?;
    if !r.is_empty() {
        return Err(Error::invalid(format!(
            "{} bytes left after the stack",
            r.remaining().len()
        )));
    }
    Ok(value)
}

/// Writes a stack with a writer translating canonical ids to `to`.
fn write_session(
    to: GameVersion,
    write: impl FnOnce(&mut Writer<'_>) -> Result<()>,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut w = Writer::with_translation(&mut out, IdTranslation::new(canonical(), to));
    write(&mut w)?;
    Ok(out)
}

/// Translates an `OPTIONAL_STREAM_CODEC` stack (`EncodedStack`) from `from` ids to `to` ids.
pub fn optional_stack(bytes: &[u8], from: GameVersion, to: GameVersion) -> Result<Vec<u8>> {
    let (count, item, patch) = read_canonical(bytes, from, |r| {
        let count = r.var_int()?;
        if count <= 0 {
            return Ok((count, None, ComponentPatch::EMPTY));
        }
        let item = ItemId::read_wire(r)?;
        let patch = ComponentPatch::read_wire(r)?;
        Ok((count, Some(item), patch))
    })?;
    write_session(to, |w| {
        if count <= 0 {
            w.var_int(0);
            return Ok(());
        }
        w.var_int(count);
        let Some(item) = item else {
            return Err(Error::invalid("a non-empty stack has an item"));
        };
        item.write(w)?;
        patch.write_wire(w)
    })
}

/// Translates an `ItemStackTemplate.STREAM_CODEC` template (`EncodedStackTemplate`):
/// `VarInt item`, `VarInt count`, component patch.
pub fn stack_template(bytes: &[u8], from: GameVersion, to: GameVersion) -> Result<Vec<u8>> {
    let (item, count, patch) = read_canonical(bytes, from, |r| {
        let item = ItemId::read_wire(r)?;
        let count = r.var_int()?;
        let patch = ComponentPatch::read_wire(r)?;
        Ok((item, count, patch))
    })?;
    write_session(to, |w| {
        item.write(w)?;
        w.var_int(count);
        patch.write_wire(w)
    })
}

/// Translates an `ItemCost.STREAM_CODEC` value (`EncodedItemCost`): `VarInt item`,
/// `VarInt count`, then the exact-predicate components (type and value, no length prefix).
pub fn item_cost(bytes: &[u8], from: GameVersion, to: GameVersion) -> Result<Vec<u8>> {
    let (item, count, components) = read_canonical(bytes, from, |r| {
        let item = ItemId::read_wire(r)?;
        let count = r.var_int()?;
        let n = r.length()?;
        let mut components: Vec<(ComponentType, ComponentValue)> = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            let ty: ComponentType = Wire::read(r)?;
            let value = r.nested(|r| ComponentValue::read_wire(ty, r))?;
            components.push((ty, value));
        }
        Ok((item, count, components))
    })?;
    write_session(to, |w| {
        item.write(w)?;
        w.var_int(count);
        w.length(components.len())?;
        for (ty, value) in &components {
            ty.write(w)?;
            value.write_wire(*ty, w)?;
        }
        Ok(())
    })
}

/// Translates a delimited stack (`DelimitedStack`, the creative-mode stack): `VarInt count`,
/// `VarInt item`, the counts, each added `(type, length-prefixed value)` and the removed types.
pub fn delimited_stack(bytes: &[u8], from: GameVersion, to: GameVersion) -> Result<Vec<u8>> {
    let source = IdTranslation::new(from, canonical());
    let mut r = Reader::with_translation(bytes, source);
    let count = r.var_int()?;
    if count <= 0 {
        return Ok(vec![0]);
    }
    let item = ItemId::read_wire(&mut r)?;
    let added = r.length()?;
    let removed = r.length()?;
    let mut values: Vec<(ComponentType, ComponentValue)> = Vec::with_capacity(added.min(64));
    for _ in 0..added {
        let ty: ComponentType = Wire::read(&mut r)?;
        let len = r.length()?;
        let raw = r.bytes(len)?;
        let mut nested = Reader::with_translation(raw, source);
        let value = nested.nested(|r| ComponentValue::read_wire(ty, r))?;
        if !nested.is_empty() {
            return Err(Error::invalid(format!(
                "{ty}: {} bytes left after the component value",
                nested.remaining().len()
            )));
        }
        values.push((ty, value));
    }
    let mut removed_types: Vec<ComponentType> = Vec::with_capacity(removed.min(64));
    for _ in 0..removed {
        removed_types.push(Wire::read(&mut r)?);
    }
    if !r.is_empty() {
        return Err(Error::invalid(format!(
            "{} bytes left after the delimited stack",
            r.remaining().len()
        )));
    }

    let target = IdTranslation::new(canonical(), to);
    let mut out = Vec::new();
    let mut w = Writer::with_translation(&mut out, target);
    w.var_int(count);
    item.write(&mut w)?;
    w.length(values.len())?;
    w.length(removed_types.len())?;
    for (ty, value) in &values {
        ty.write(&mut w)?;
        let mut encoded = Vec::new();
        {
            let mut nested = Writer::with_translation(&mut encoded, target);
            value.write_wire(*ty, &mut nested)?;
        }
        w.length(encoded.len())?;
        w.bytes(&encoded);
    }
    for ty in &removed_types {
        ty.write(&mut w)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::registry::{Holder, Ref, SoundEvents};

    /// The first translated `(26.3, 26.4)` id pair of `registry`, shifted or not.
    fn pair(registry: &str) -> (u32, u32) {
        let table = plank_data::translation::registry(registry).expect("a translated registry");
        for (old, new) in table.from_26_3.iter().enumerate() {
            if let Some(new) = new {
                return (u32::try_from(old).unwrap(), *new);
            }
        }
        panic!("{registry} has no translated id");
    }

    /// The first `(26.3, 26.4)` id pair of `registry` whose ids differ.
    fn shifted(registry: &str) -> (u32, u32) {
        let table = plank_data::translation::registry(registry).expect("a translated registry");
        for (old, new) in table.from_26_3.iter().enumerate() {
            if let Some(new) = new
                && usize::try_from(*new).unwrap() != old
            {
                return (u32::try_from(old).unwrap(), *new);
            }
        }
        panic!("{registry} has no shifted id");
    }

    fn varint(value: i32) -> Vec<u8> {
        let mut out = Vec::new();
        Writer::new(&mut out).var_int(value);
        out
    }

    #[test]
    fn optional_stack_translates_the_item_and_round_trips() {
        let (old, new) = shifted("minecraft:item");
        let mut bytes = varint(1);
        bytes.extend(varint(i32::try_from(old).unwrap()));
        bytes.extend([0, 0]);

        let translated = optional_stack(&bytes, GameVersion::V26_3, GameVersion::V26_4).unwrap();
        let mut expected = varint(1);
        expected.extend(varint(i32::try_from(new).unwrap()));
        expected.extend([0, 0]);
        assert_eq!(translated, expected);

        let back = optional_stack(&translated, GameVersion::V26_4, GameVersion::V26_3).unwrap();
        assert_eq!(back, bytes);
    }

    #[test]
    fn empty_stack_stays_empty() {
        assert_eq!(
            optional_stack(&[0], GameVersion::V26_3, GameVersion::V26_4).unwrap(),
            [0]
        );
    }

    #[test]
    fn template_translates_the_item() {
        let (old, _) = shifted("minecraft:item");
        let mut bytes = varint(i32::try_from(old).unwrap());
        bytes.extend(varint(3));
        bytes.extend([0, 0]);
        let translated = stack_template(&bytes, GameVersion::V26_3, GameVersion::V26_4).unwrap();
        assert_ne!(translated, bytes);
        let back = stack_template(&translated, GameVersion::V26_4, GameVersion::V26_3).unwrap();
        assert_eq!(back, bytes);
    }

    #[test]
    fn item_cost_translates_the_item() {
        let (old, _) = shifted("minecraft:item");
        let mut bytes = varint(i32::try_from(old).unwrap());
        bytes.extend(varint(2));
        bytes.push(0);
        let translated = item_cost(&bytes, GameVersion::V26_3, GameVersion::V26_4).unwrap();
        assert_ne!(translated, bytes);
        let back = item_cost(&translated, GameVersion::V26_4, GameVersion::V26_3).unwrap();
        assert_eq!(back, bytes);
    }

    /// Writes a canonical stack keeping one component patch as 26.3 wire bytes.
    fn stack_26_3(item: ItemId, patch: &ComponentPatch) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut w = Writer::with_translation(
            &mut bytes,
            IdTranslation::new(GameVersion::V26_4, GameVersion::V26_3),
        );
        w.var_int(1);
        item.write(&mut w).unwrap();
        patch.write_wire(&mut w).unwrap();
        bytes
    }

    /// A stack with one holder component translates the holder's registry id.
    #[test]
    fn holder_component_is_translated() {
        let (old, new) = shifted("minecraft:sound_event");
        let item = ItemId::from_name("minecraft:stone").unwrap();
        let mut patch = ComponentPatch::new();
        patch.set(
            ComponentType::BREAK_SOUND,
            ComponentValue::Sound(Arc::new(Holder::Reference(
                Ref::<SoundEvents>::from_id(new).unwrap(),
            ))),
        );
        let bytes = stack_26_3(item, &patch);
        // The 26.3 wire really carries the 26.3 holder id.
        let mut old_reader = Reader::with_translation(
            &bytes[..],
            IdTranslation::new(GameVersion::V26_4, GameVersion::V26_3),
        );
        assert_eq!(old_reader.var_int().unwrap(), 1);
        let _ = ItemId::read_wire(&mut old_reader).unwrap();
        // (component type and holder ids are written in 26.3 space by `stack_26_3`)

        let translated = optional_stack(&bytes, GameVersion::V26_3, GameVersion::V26_4).unwrap();
        assert_ne!(translated, bytes);

        // The 26.4 bytes carry the canonical holder id and decode back to it.
        let mut r = Reader::new(&translated);
        assert_eq!(r.var_int().unwrap(), 1);
        let _ = ItemId::read_wire(&mut r).unwrap();
        let decoded = ComponentPatch::read_wire(&mut r).unwrap();
        let Some(Some(ComponentValue::Sound(holder))) = decoded.entry(ComponentType::BREAK_SOUND)
        else {
            panic!("the sound did not survive the translation");
        };
        assert_eq!(
            **holder,
            Holder::Reference(Ref::<SoundEvents>::from_id(new).unwrap())
        );
        // The translated wire really used the 26.4 id.
        assert_eq!(
            IdTranslation::new(GameVersion::V26_3, GameVersion::V26_4)
                .map("minecraft:sound_event", old)
                .unwrap(),
            new
        );
    }

    /// A potion-contents component translates its potion id.
    #[test]
    fn potion_contents_component_is_translated() {
        use crate::components::potion::PotionContents;
        use crate::registry::Potions;

        // The potion ids are not shifted between the two versions, so take any pair.
        let (old, new) = pair("minecraft:potion");
        let item = ItemId::from_name("minecraft:potion").unwrap();
        let mut patch = ComponentPatch::new();
        patch.set(
            ComponentType::POTION_CONTENTS,
            ComponentValue::PotionContents(Arc::new(PotionContents {
                potion: Some(Ref::<Potions>::from_id(new).unwrap()),
                ..PotionContents::default()
            })),
        );
        let bytes = stack_26_3(item, &patch);
        let translated = optional_stack(&bytes, GameVersion::V26_3, GameVersion::V26_4)
            .expect("a potion-contents stack translates");

        let mut r = Reader::new(&translated);
        assert_eq!(r.var_int().unwrap(), 1);
        let _ = ItemId::read_wire(&mut r).unwrap();
        let decoded = ComponentPatch::read_wire(&mut r).unwrap();
        assert!(r.is_empty());
        let Some(Some(ComponentValue::PotionContents(contents))) =
            decoded.entry(ComponentType::POTION_CONTENTS)
        else {
            panic!("the potion contents did not survive the translation");
        };
        assert_eq!(contents.potion, Some(Ref::<Potions>::from_id(new).unwrap()));
        assert_eq!(
            IdTranslation::new(GameVersion::V26_3, GameVersion::V26_4)
                .map("minecraft:potion", old)
                .unwrap(),
            new
        );
    }

    /// A component with the generic registry-reference codec (`Spec::Ref`) translates too.
    #[test]
    fn ref_component_is_translated() {
        let (old, new) = shifted("minecraft:jukebox_song");
        let item = ItemId::from_name("minecraft:stone").unwrap();
        let mut patch = ComponentPatch::new();
        patch.set(ComponentType::JUKEBOX_PLAYABLE, ComponentValue::Ref(new));
        let bytes = stack_26_3(item, &patch);

        let translated = optional_stack(&bytes, GameVersion::V26_3, GameVersion::V26_4).unwrap();
        assert_ne!(translated, bytes);

        let mut r = Reader::new(&translated);
        assert_eq!(r.var_int().unwrap(), 1);
        let _ = ItemId::read_wire(&mut r).unwrap();
        let decoded = ComponentPatch::read_wire(&mut r).unwrap();
        let Some(Some(ComponentValue::Ref(id))) = decoded.entry(ComponentType::JUKEBOX_PLAYABLE)
        else {
            panic!("the jukebox song did not survive the translation");
        };
        assert_eq!(*id, new);
        assert_eq!(
            IdTranslation::new(GameVersion::V26_3, GameVersion::V26_4)
                .map("minecraft:jukebox_song", old)
                .unwrap(),
            new
        );
    }

    /// The component type id itself goes through the translation.
    #[test]
    fn component_type_is_translated() {
        let table = plank_data::translation::registry("minecraft:data_component_type").unwrap();
        let Some((old, new)) = table
            .from_26_3
            .iter()
            .enumerate()
            .find_map(|(old, new)| new.map(|new| (old, usize::try_from(new).unwrap())))
            .filter(|(old, new)| old != new)
        else {
            return;
        };
        let ty = ComponentType::from_raw(u32::try_from(old).unwrap()).unwrap();

        let mut encoded = Vec::new();
        ty.write(&mut Writer::new(&mut encoded)).unwrap();
        assert_eq!(encoded, varint(i32::try_from(old).unwrap()));

        let mut translated = Vec::new();
        ty.write(&mut Writer::with_translation(
            &mut translated,
            IdTranslation::new(GameVersion::V26_3, GameVersion::V26_4),
        ))
        .unwrap();
        assert_eq!(translated, varint(i32::try_from(new).unwrap()));

        let mut r = Reader::with_translation(
            &translated,
            IdTranslation::new(GameVersion::V26_4, GameVersion::V26_3),
        );
        assert_eq!(ComponentType::read(&mut r).unwrap(), ty);
    }
}
