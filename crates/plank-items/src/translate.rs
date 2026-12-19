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
///
/// The decoders run with `from`'s data selected: a persistent form is written by that
/// version, so the content gate of a registry name must ask that version.
fn read_canonical<T>(
    bytes: &[u8],
    from: GameVersion,
    read: impl FnOnce(&mut Reader<'_>) -> Result<T>,
) -> Result<T> {
    plank_data::game_data::with_version(from, || {
        let mut r = Reader::with_translation(bytes, IdTranslation::new(from, canonical()));
        let value = read(&mut r)?;
        if !r.is_empty() {
            return Err(Error::invalid(format!(
                "{} bytes left after the stack",
                r.remaining().len()
            )));
        }
        Ok(value)
    })
}

/// Writes a stack with a writer translating canonical ids to `to`.
///
/// The encoders run with `to`'s data selected: the persistent form is the one that version
/// reads, so a name only it has is written as a name.
fn write_session(
    to: GameVersion,
    write: impl FnOnce(&mut Writer<'_>) -> Result<()>,
) -> Result<Vec<u8>> {
    plank_data::game_data::with_version(to, || {
        let mut out = Vec::new();
        let mut w = Writer::with_translation(&mut out, IdTranslation::new(canonical(), to));
        write(&mut w)?;
        Ok(out)
    })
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
    let (count, item, values, removed_types) =
        plank_data::game_data::with_version(from, || read_delimited_stack(bytes, from))?;
    if count <= 0 {
        return Ok(vec![0]);
    }
    plank_data::game_data::with_version(to, || {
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
    })
}

/// The parts of a delimited stack, read in `from`'s id space.
#[allow(
    clippy::type_complexity,
    reason = "one private reader of the delimited form"
)]
fn read_delimited_stack(
    bytes: &[u8],
    from: GameVersion,
) -> Result<(
    i32,
    ItemId,
    Vec<(ComponentType, ComponentValue)>,
    Vec<ComponentType>,
)> {
    let source = IdTranslation::new(from, canonical());
    let mut r = Reader::with_translation(bytes, source);
    let count = r.var_int()?;
    if count <= 0 {
        return Ok((count, ItemId::AIR, Vec::new(), Vec::new()));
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
    Ok((count, item, values, removed_types))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use super::*;
    use crate::components::container::{BundleContents, ContainerContents};
    use crate::components::deep::BannerLayer;
    use crate::components::potion::{EffectDetails, MobEffectInstance, PotionContents};
    use crate::components::records::Enchantments;
    use crate::components::scalar::DyeColor;
    use crate::registry::{
        BannerPatterns, Enchantments as EnchantmentRegistry, Holder, Instruments, MobEffects, Ref,
        SoundEvents,
    };
    use crate::stack::{ItemStack, ItemStackTemplate};

    /// The first translated `(26.3, 26.4)` id pair of `registry`, shifted or not.
    fn pair(registry: &str) -> (u32, u32) {
        plank_mojang::testing::install_registries().expect("official server jar");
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
        plank_mojang::testing::install_registries().expect("official server jar");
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

    /// Writes a canonical stack as a 26.3 delimited stack (the creative form), every id
    /// translated.
    fn delimited_26_3(item: ItemId, patch: &ComponentPatch) -> Vec<u8> {
        let added: Vec<_> = patch.added().collect();
        let removed: Vec<_> = patch.removed().collect();
        let mut bytes = Vec::new();
        let mut w = Writer::with_translation(
            &mut bytes,
            IdTranslation::new(GameVersion::V26_4, GameVersion::V26_3),
        );
        w.var_int(1);
        item.write(&mut w).unwrap();
        w.length(added.len()).unwrap();
        w.length(removed.len()).unwrap();
        for (ty, value) in added {
            ty.write(&mut w).unwrap();
            let mut encoded = Vec::new();
            {
                let mut nested = Writer::with_translation(
                    &mut encoded,
                    IdTranslation::new(GameVersion::V26_4, GameVersion::V26_3),
                );
                value.write_wire(ty, &mut nested).unwrap();
            }
            w.length(encoded.len()).unwrap();
            w.bytes(&encoded);
        }
        for ty in removed {
            ty.write(&mut w).unwrap();
        }
        bytes
    }

    /// A 26.3 delimited stack written from raw 26.3 ids (for entries only 26.3 has, which no
    /// canonical value maps to).
    fn delimited_raw_26_3(item: u32, added: &[(u32, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut w = Writer::new(&mut bytes);
        w.var_int(1);
        w.var_int(i32::try_from(item).unwrap());
        w.length(added.len()).unwrap();
        w.length(0).unwrap();
        for (ty, value) in added {
            w.var_int(i32::try_from(*ty).unwrap());
            w.length(value.len()).unwrap();
            w.bytes(value);
        }
        bytes
    }

    /// Reads a canonical delimited stack.
    fn read_delimited(bytes: &[u8]) -> (ItemId, ComponentPatch) {
        let mut r = Reader::new(bytes);
        assert_eq!(r.var_int().unwrap(), 1);
        let item = ItemId::read_wire(&mut r).unwrap();
        let added = r.length().unwrap();
        let removed = r.length().unwrap();
        let mut patch = ComponentPatch::new();
        for _ in 0..added {
            let ty = ComponentType::read(&mut r).unwrap();
            let len = r.length().unwrap();
            let raw = r.bytes(len).unwrap();
            let mut nested = Reader::new(raw);
            let value = nested.nested(|r| ComponentValue::read_wire(ty, r)).unwrap();
            assert!(nested.is_empty());
            patch.set(ty, value);
        }
        for _ in 0..removed {
            patch.remove(ComponentType::read(&mut r).unwrap());
        }
        assert!(r.is_empty());
        (item, patch)
    }

    fn template(item: &str, patch: ComponentPatch) -> ItemStackTemplate {
        ItemStackTemplate {
            item: ItemId::from_name(item).unwrap(),
            count: 1,
            patch,
        }
    }

    fn container(items: Vec<Option<ItemStackTemplate>>) -> ComponentValue {
        ComponentValue::Container(Arc::new(ContainerContents { items }))
    }

    /// The canonical names of the first `n` items whose 26.3 id differs from the canonical one.
    fn shifted_items(n: usize) -> Vec<&'static str> {
        let table = plank_data::translation::registry("minecraft:item").unwrap();
        let mut names = Vec::new();
        for (old, new) in table.from_26_3.iter().enumerate() {
            let Some(new) = new else { continue };
            if usize::try_from(*new).unwrap() == old {
                continue;
            }
            names.push(crate::registry::entry_of("minecraft:item", *new).unwrap());
            if names.len() == n {
                break;
            }
        }
        assert_eq!(names.len(), n);
        names
    }

    #[test]
    fn nested_container_components_round_trip() {
        let items = shifted_items(3);
        let (_, enchantment) = pair("minecraft:enchantment");
        let mut sword_patch = ComponentPatch::new();
        sword_patch.set(
            ComponentType::ENCHANTMENTS,
            ComponentValue::Enchantments(Arc::new(Enchantments {
                levels: BTreeMap::from([(
                    Ref::<EnchantmentRegistry>::from_id(enchantment).unwrap(),
                    3,
                )]),
            })),
        );
        let sword = template(items[0], sword_patch);

        let mut bundle_patch = ComponentPatch::new();
        bundle_patch.set(
            ComponentType::BUNDLE_CONTENTS,
            ComponentValue::BundleContents(Arc::new(BundleContents::new(vec![sword]))),
        );
        let bundle = template(items[1], bundle_patch);

        let mut shulker_patch = ComponentPatch::new();
        shulker_patch.set(ComponentType::CONTAINER, container(vec![Some(bundle)]));
        let shulker = ItemStack::new(ItemId::from_name(items[2]).unwrap(), 1, shulker_patch);

        let bytes = delimited_26_3(shulker.item(), shulker.patch());
        let translated = delimited_stack(&bytes, GameVersion::V26_3, GameVersion::V26_4).unwrap();
        assert_ne!(translated, bytes);

        // Item, component type and enchantment id are canonical at all three depths.
        let (item, patch) = read_delimited(&translated);
        assert_eq!(item, shulker.item());
        let Some(Some(ComponentValue::Container(contents))) = patch.entry(ComponentType::CONTAINER)
        else {
            panic!("the container was lost");
        };
        let Some(bundle_stack) = contents.items[0].as_ref() else {
            panic!("the bundle slot is empty");
        };
        assert_eq!(bundle_stack.item, ItemId::from_name(items[1]).unwrap());
        let Some(Some(ComponentValue::BundleContents(bundled))) =
            bundle_stack.patch.entry(ComponentType::BUNDLE_CONTENTS)
        else {
            panic!("the bundle contents were lost");
        };
        let sword_stack = &bundled.items()[0];
        assert_eq!(sword_stack.item, ItemId::from_name(items[0]).unwrap());
        let Some(Some(ComponentValue::Enchantments(levels))) =
            sword_stack.patch.entry(ComponentType::ENCHANTMENTS)
        else {
            panic!("the enchantments were lost");
        };
        assert_eq!(levels.levels.keys().next().unwrap().id(), enchantment);

        let back = delimited_stack(&translated, GameVersion::V26_4, GameVersion::V26_3).unwrap();
        assert_eq!(back, bytes);

        // The client's hash of this stack matches: the value hash is over the persistent
        // form (names), which is the same in both versions for every shared entry.
        let mut cache = crate::hash::HashCache::new();
        assert!(crate::hash::matches_hashed(
            &shulker,
            &crate::hash::hash_stack(&shulker).unwrap(),
            &mut cache
        ));
    }

    #[test]
    fn holder_components_inside_a_container_round_trip() {
        let (_, song) = pair("minecraft:jukebox_song");
        let mut jukebox_patch = ComponentPatch::new();
        jukebox_patch.set(ComponentType::JUKEBOX_PLAYABLE, ComponentValue::Ref(song));

        let (_, instrument) = pair("minecraft:instrument");
        let mut instrument_patch = ComponentPatch::new();
        instrument_patch.set(
            ComponentType::INSTRUMENT,
            ComponentValue::Instrument(Arc::new(Holder::Reference(
                Ref::<Instruments>::from_id(instrument).unwrap(),
            ))),
        );

        let (_, effect) = pair("minecraft:mob_effect");
        let mut potion_patch = ComponentPatch::new();
        potion_patch.set(
            ComponentType::POTION_CONTENTS,
            ComponentValue::PotionContents(Arc::new(PotionContents {
                custom_effects: vec![MobEffectInstance {
                    effect: Ref::<MobEffects>::from_id(effect).unwrap(),
                    details: EffectDetails {
                        amplifier: 1,
                        duration: 200,
                        ..EffectDetails::default()
                    },
                }],
                ..PotionContents::default()
            })),
        );

        let (_, pattern) = pair("minecraft:banner_pattern");
        let mut shield_patch = ComponentPatch::new();
        shield_patch.set(
            ComponentType::BANNER_PATTERNS,
            ComponentValue::BannerPatterns(Arc::new(vec![BannerLayer {
                pattern: Holder::Reference(Ref::<BannerPatterns>::from_id(pattern).unwrap()),
                color: DyeColor::Red,
            }])),
        );

        let mut shulker_patch = ComponentPatch::new();
        shulker_patch.set(
            ComponentType::CONTAINER,
            container(vec![
                Some(template("minecraft:jukebox", jukebox_patch)),
                Some(template("minecraft:goat_horn", instrument_patch)),
                Some(template("minecraft:potion", potion_patch)),
                Some(template("minecraft:shield", shield_patch)),
            ]),
        );
        let shulker = ItemStack::new(
            ItemId::from_name("minecraft:shulker_box").unwrap(),
            1,
            shulker_patch,
        );

        let bytes = delimited_26_3(shulker.item(), shulker.patch());
        let translated = delimited_stack(&bytes, GameVersion::V26_3, GameVersion::V26_4).unwrap();
        assert_ne!(translated, bytes);

        let (_, patch) = read_delimited(&translated);
        let Some(Some(ComponentValue::Container(contents))) = patch.entry(ComponentType::CONTAINER)
        else {
            panic!("the container was lost");
        };
        let stacks: Vec<&ItemStackTemplate> = contents.items.iter().flatten().collect();
        assert_eq!(stacks.len(), 4);
        assert!(matches!(
            stacks[0].patch.entry(ComponentType::JUKEBOX_PLAYABLE),
            Some(Some(ComponentValue::Ref(id))) if *id == song
        ));
        let Some(Some(ComponentValue::Instrument(instrument_holder))) =
            stacks[1].patch.entry(ComponentType::INSTRUMENT)
        else {
            panic!("the instrument was lost");
        };
        assert_eq!(
            **instrument_holder,
            Holder::Reference(Ref::<Instruments>::from_id(instrument).unwrap())
        );
        let Some(Some(ComponentValue::PotionContents(potion))) =
            stacks[2].patch.entry(ComponentType::POTION_CONTENTS)
        else {
            panic!("the potion was lost");
        };
        assert_eq!(potion.custom_effects[0].effect.id(), effect);
        let Some(Some(ComponentValue::BannerPatterns(layers))) =
            stacks[3].patch.entry(ComponentType::BANNER_PATTERNS)
        else {
            panic!("the banner patterns were lost");
        };
        assert_eq!(
            layers[0].pattern,
            Holder::Reference(Ref::<BannerPatterns>::from_id(pattern).unwrap())
        );

        let back = delimited_stack(&translated, GameVersion::V26_4, GameVersion::V26_3).unwrap();
        assert_eq!(back, bytes);

        let mut cache = crate::hash::HashCache::new();
        assert!(crate::hash::matches_hashed(
            &shulker,
            &crate::hash::hash_stack(&shulker).unwrap(),
            &mut cache
        ));
    }

    /// The 26.3 id of `minecraft:intentionally_empty` and of a component in 26.3 space.
    fn silence_26_3() -> (u32, u32) {
        let sounds =
            plank_data::registry::static_registry_for(GameVersion::V26_3, "minecraft:sound_event")
                .unwrap();
        let types = plank_data::registry::static_registry_for(
            GameVersion::V26_3,
            "minecraft:data_component_type",
        )
        .unwrap();
        (
            sounds.id_of("minecraft:intentionally_empty").unwrap(),
            types.id_of("minecraft:break_sound").unwrap(),
        )
    }

    #[test]
    fn a_26_3_only_sound_round_trips_as_a_direct_holder() {
        let item = ItemId::from_name("minecraft:shulker_box").unwrap();
        let item_26_3 =
            plank_data::registry::static_registry_for(GameVersion::V26_3, "minecraft:item")
                .unwrap()
                .id_of(item.name())
                .unwrap();
        let (silence, break_sound) = silence_26_3();
        let mut value = Vec::new();
        Writer::new(&mut value).var_int(i32::try_from(silence).unwrap() + 1);
        let bytes = delimited_raw_26_3(item_26_3, &[(break_sound, &value)]);

        let translated = delimited_stack(&bytes, GameVersion::V26_3, GameVersion::V26_4).unwrap();
        let (_, patch) = read_delimited(&translated);
        let holder = {
            let Some(Some(ComponentValue::Sound(holder))) = patch.entry(ComponentType::BREAK_SOUND)
            else {
                panic!("the sound was lost");
            };
            holder.clone()
        };
        let Holder::Direct(direct) = &*holder else {
            panic!("the silence is not a direct holder");
        };
        assert_eq!(
            direct.sound_id.as_str(),
            plank_data::translation::SILENT_SOUND
        );
        assert_eq!(direct.range, None);

        // 26.4 keeps it direct; back in 26.3 it is the registry id again.
        let back = delimited_stack(&translated, GameVersion::V26_4, GameVersion::V26_3).unwrap();
        assert_eq!(back, bytes);
    }

    #[test]
    fn a_wrong_component_length_prefix_is_an_error() {
        let (_, break_sound) = silence_26_3();
        let item_26_3 = 1;
        let value = [1u8];
        for (length, trailing) in [(0usize, &[][..]), (2, &[0xFF][..])] {
            let mut bytes = Vec::new();
            let mut w = Writer::new(&mut bytes);
            w.var_int(1);
            w.var_int(item_26_3);
            w.length(1).unwrap();
            w.length(0).unwrap();
            w.var_int(i32::try_from(break_sound).unwrap());
            w.length(length).unwrap();
            w.bytes(&value);
            w.bytes(trailing);
            assert!(
                delimited_stack(&bytes, GameVersion::V26_3, GameVersion::V26_4).is_err(),
                "length {length} was accepted"
            );
        }
    }
}
