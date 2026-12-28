//! Codec round trips over the default components of every item, plus stacks, patches,
//! normalisation, creative validation, hashed stacks and slot lists.

#![allow(clippy::disallowed_methods, reason = "tests of the codec itself")]

use std::borrow::Cow;
use std::sync::Arc;

use plank_items::codec::ErrorKind;
use plank_items::components::text::Text;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::hash::{
    HashCache, HashOps, HashedStackRef, component_hash, hash_stack, matches_hashed,
};
use plank_items::ops::{JsonOps, NbtOps, Ops};
use plank_items::slot::{ItemSlot, decode_slot_list, encode_slot_list};
use plank_items::wire::{
    DelimitedStackRef, Reader, Writer, decode_delimited_stack, decode_optional_stack,
    encode_optional_stack,
};
use plank_items::{Codec, ComponentPatch, ItemId, ItemStack, defaults};
use plank_nbt::{Compound, Tag};
use plank_types::TextComponent;

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap_or_else(|| panic!("unknown item {name}"))
}

fn every_default() -> Vec<(ItemId, ComponentType, ComponentValue)> {
    let mut out = Vec::new();
    for raw in 0u32.. {
        let Some(id) = ItemId::from_raw(raw) else {
            break;
        };
        for (ty, value) in defaults::of(id).iter() {
            out.push((id, ty, value.clone()));
        }
    }
    out
}

#[test]
fn defaults_decode_and_round_trip_json() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for version in plank_data::game_version::ALL {
        plank_data::game_data::with_version(version, || {
            let loaded = defaults::load_for(version);
            assert!(
                loaded.is_ok(),
                "{version}: defaults failed to decode: {:?}",
                loaded.err()
            );
            let raw = defaults::raw_json_for(version);
            assert!(raw.is_ok(), "{version}: {:?}", raw.err());
            let raw = raw.unwrap_or_default();
            let registry =
                plank_data::registry::static_registry_for(version, "minecraft:item").unwrap();
            assert_eq!(raw.len(), registry.len(), "{version}");
            if version == plank_data::GameVersion::V26_3 {
                assert_eq!(raw.len(), 1658, "the 26.3 item defaults");
            }
            let mut checked = 0;
            for (name, components) in &raw {
                let id = item(name);
                let item_defaults = defaults::of(id);
                assert_eq!(item_defaults.len(), components.len(), "{version} {name}");
                for (key, json) in components {
                    let ty = ComponentType::from_name(key).unwrap_or_else(|| panic!("{key}"));
                    let value = item_defaults
                        .get(ty)
                        .unwrap_or_else(|| panic!("{version} {name} {key}"));
                    let encoded = value.encode(ty, &JsonOps);
                    let encoded = encoded.unwrap_or_else(|e| {
                        panic!("{version} {name} {key}: encoding: {e}");
                    });
                    if version == plank_data::GameVersion::V26_3 {
                        // 26.3: the re-encoded defaults are the file's JSON exactly.
                        assert_eq!(Some(&encoded), Some(json), "{version} {name} {key}");
                    } else {
                        // Default-valued fields may be omitted on encode, so compare the
                        // decoded value of the encoded JSON: it must be the same component
                        // value.
                        let round_tripped = ComponentValue::decode(ty, &JsonOps, &encoded)
                            .unwrap_or_else(|e| {
                                panic!("{version} {name} {key}: decoding {encoded}: {e}");
                            });
                        assert_eq!(
                            &round_tripped, value,
                            "{version} {name} {key}: {encoded} (from {json})"
                        );
                    }
                    // Only the types of wave W2-E may be kept raw.
                    assert_eq!(
                        matches!(value, ComponentValue::Raw(_)),
                        !ty.is_modelled(),
                        "{version} {name} {key}"
                    );
                    checked += 1;
                }
            }
            assert!(checked > 20_000, "{version}: only {checked} values checked");
        });
    }
}

#[test]
fn nbt_round_trip() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for (id, ty, value) in every_default() {
        if !ty.is_modelled() {
            continue;
        }
        let nbt = value.encode(ty, &NbtOps);
        assert!(nbt.is_ok(), "{id} {ty}: {nbt:?}");
        let nbt = nbt.unwrap_or(Tag::Byte(0));
        let back = ComponentValue::decode(ty, &NbtOps, &nbt);
        assert_eq!(back.as_ref().ok(), Some(&value), "{id} {ty}: {back:?}");
        // Through the binary form too.
        let bytes = plank_nbt::to_network_bytes(&nbt).unwrap_or_default();
        let (tag, _) = plank_nbt::from_network_bytes(&bytes).unwrap_or((None, 0));
        assert_eq!(tag.as_ref(), Some(&nbt), "{id} {ty}");
    }

    let stack = sample_stack();
    let nbt = stack.to_nbt();
    assert!(nbt.is_ok(), "{nbt:?}");
    let nbt = nbt.unwrap_or_default();
    assert_eq!(nbt.string("id"), Some("minecraft:diamond_sword"));
    assert_eq!(nbt.int("count"), Some(1));
    assert!(nbt.compound("components").is_some());
    assert_eq!(ItemStack::from_nbt(&nbt).ok(), Some(stack));

    // `count` is always written; `components` only when the patch is not empty.
    let plain = ItemStack::of(item("stone"), 64)
        .to_nbt()
        .unwrap_or_default();
    assert_eq!(
        plain,
        Compound::new()
            .with("id", "minecraft:stone")
            .with("count", Tag::Int(64))
    );
    assert!(ItemStack::from_nbt(&Compound::new().with("id", "minecraft:air")).is_err());
    assert!(
        ItemStack::from_nbt(
            &Compound::new()
                .with("id", "minecraft:stone")
                .with("count", Tag::Int(100))
        )
        .is_err()
    );
}

#[test]
fn wire_round_trip() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for (id, ty, value) in every_default() {
        if !ty.is_modelled() {
            continue;
        }
        let mut bytes = Vec::new();
        let written = value.write_wire(ty, &mut Writer::new(&mut bytes));
        assert!(written.is_ok(), "{id} {ty}: {written:?}");
        let mut r = Reader::new(&bytes);
        let back = ComponentValue::read_wire(ty, &mut r);
        assert_eq!(back.as_ref().ok(), Some(&value), "{id} {ty}: {back:?}");
        assert!(r.is_empty(), "{id} {ty}: bytes left");
    }

    let stack = sample_stack();
    let bytes = encode_optional_stack(&stack);
    assert!(bytes.is_ok(), "{bytes:?}");
    let bytes = bytes.unwrap_or_default();
    assert_eq!(decode_optional_stack(&bytes).ok(), Some(stack.clone()));
    assert_eq!(encode_optional_stack(&ItemStack::EMPTY).ok(), Some(vec![0]));
    assert_eq!(decode_optional_stack(&[0]).ok(), Some(ItemStack::EMPTY));
    // Trailing bytes are an error.
    let mut long = bytes.clone();
    long.push(0);
    assert!(decode_optional_stack(&long).is_err());

    // The delimited form decodes to the same stack.
    let delimited = delimited_parts(&stack);
    let added: Vec<(i32, &[u8])> = delimited.0.iter().map(|(t, b)| (*t, &b[..])).collect();
    let decoded = decode_delimited_stack(&DelimitedStackRef {
        count: stack.count(),
        item: i32::from(stack.item().raw()),
        added: &added,
        removed: &delimited.1,
    });
    assert_eq!(decoded.ok(), Some(stack));
}

#[test]
fn normalise_drops_default_values() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let stone = item("stone");
    let mut patch = ComponentPatch::new();
    // Equal to the default: dropped.
    patch.set(ComponentType::MAX_STACK_SIZE, ComponentValue::Int(64));
    // Removing a type stone does not have: dropped.
    patch.remove(ComponentType::DAMAGE);
    let stack = ItemStack::new(stone, 1, patch);
    assert!(stack.patch().is_empty(), "{:?}", stack.patch());

    let mut patch = ComponentPatch::new();
    patch.set(ComponentType::MAX_STACK_SIZE, ComponentValue::Int(16));
    patch.remove(ComponentType::ITEM_NAME);
    let stack = ItemStack::new(stone, 1, patch);
    assert_eq!(stack.patch().len(), 2);
    assert_eq!(stack.max_stack_size(), 16);
    assert!(!stack.has(ComponentType::ITEM_NAME));

    // `set` and `remove` normalise too.
    let mut stack = ItemStack::of(stone, 1);
    stack.set(ComponentType::MAX_STACK_SIZE, ComponentValue::Int(64));
    stack.remove(ComponentType::FOOD);
    assert!(stack.patch().is_empty());

    // Equality of stacks is item and patch equality, regardless of entry order.
    let mut a = ComponentPatch::new();
    a.set(ComponentType::DAMAGE, ComponentValue::Int(3));
    a.set(ComponentType::REPAIR_COST, ComponentValue::Int(1));
    let mut b = ComponentPatch::new();
    b.set(ComponentType::REPAIR_COST, ComponentValue::Int(1));
    b.set(ComponentType::DAMAGE, ComponentValue::Int(3));
    let sword = item("diamond_sword");
    assert!(ItemStack::new(sword, 1, a).is_same_item_same_components(&ItemStack::new(sword, 1, b)));
}

/// Checks that find every text readable.
struct ReadsAll;

impl plank_items::strict::ClientChecks for ReadsAll {
    fn selector(&self, _: &str) -> bool {
        true
    }
    fn nbt_path(&self, _: &str) -> bool {
        true
    }
    fn block_pos(&self, _: &str) -> bool {
        true
    }
    fn link(&self, _: &str) -> bool {
        true
    }
    fn item_predicate(&self, _: &plank_nbt::Tag) -> plank_items::codec::Result<()> {
        Ok(())
    }
}

#[test]
fn creative_validation() {
    use plank_items::creative::validate_creative_stack;
    plank_mojang::testing::install_registries().expect("official server jar");
    let stone = i32::from(item("stone").raw());
    let ok = validate_creative_stack(
        &DelimitedStackRef {
            count: 64,
            item: stone,
            added: &[],
            removed: &[],
        },
        &ReadsAll,
    );
    assert_eq!(ok.ok(), Some(ItemStack::of(item("stone"), 64)));
    // Count above 99 fails the persistent re-encode.
    assert!(
        validate_creative_stack(
            &DelimitedStackRef {
                count: 100,
                item: stone,
                added: &[],
                removed: &[]
            },
            &ReadsAll
        )
        .is_err()
    );
    // Air with a positive count.
    assert!(
        validate_creative_stack(
            &DelimitedStackRef {
                count: 1,
                item: 0,
                added: &[],
                removed: &[]
            },
            &ReadsAll
        )
        .is_err()
    );
    // A value that does not consume its bytes.
    let damage = i32::from(ComponentType::DAMAGE.raw());
    let extra: &[(i32, &[u8])] = &[(damage, &[1, 0])];
    assert!(
        validate_creative_stack(
            &DelimitedStackRef {
                count: 1,
                item: stone,
                added: extra,
                removed: &[]
            },
            &ReadsAll
        )
        .is_err()
    );
    // A negative damage is out of range.
    let negative: &[(i32, &[u8])] = &[(damage, &[0xFF, 0xFF, 0xFF, 0xFF, 0x0F])];
    assert!(
        validate_creative_stack(
            &DelimitedStackRef {
                count: 1,
                item: stone,
                added: negative,
                removed: &[]
            },
            &ReadsAll
        )
        .is_err()
    );
    // Every component type decodes: `food` {nutrition 1, saturation 0, can_always_eat false}.
    let food = i32::from(ComponentType::FOOD.raw());
    let modelled: &[(i32, &[u8])] = &[(food, &[1, 0, 0, 0, 0, 0])];
    let decoded = validate_creative_stack(
        &DelimitedStackRef {
            count: 1,
            item: stone,
            added: modelled,
            removed: &[],
        },
        &ReadsAll,
    );
    assert!(decoded.is_ok_and(|stack| stack.has(ComponentType::FOOD)));
    // What Plank does not model is unsupported: a `can_break` block predicate with item
    // sub-predicates (one predicate, no blocks/state/nbt, no exact components, one partial).
    let can_break = i32::from(ComponentType::CAN_BREAK.raw());
    let unmodelled: &[(i32, &[u8])] = &[(can_break, &[1, 0, 0, 0, 0, 1])];
    let error = validate_creative_stack(
        &DelimitedStackRef {
            count: 1,
            item: stone,
            added: unmodelled,
            removed: &[],
        },
        &ReadsAll,
    );
    assert_eq!(error.err().map(|e| e.kind()), Some(ErrorKind::Unsupported));
    // An empty stack is fine.
    assert_eq!(
        validate_creative_stack(&DelimitedStackRef::default(), &ReadsAll).ok(),
        Some(ItemStack::EMPTY)
    );
}

#[test]
fn hashed_stacks_match_their_own_hashes() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let stack = sample_stack();
    let hashed = hash_stack(&stack);
    assert!(hashed.is_some());
    let hashed = hashed.unwrap_or_default();
    let mut cache = HashCache::new();
    assert!(matches_hashed(&stack, &hashed, &mut cache));
    let mut wrong = hashed.clone();
    wrong.count += 1;
    assert!(!matches_hashed(&stack, &wrong, &mut cache));
    let mut wrong = hashed;
    wrong.added = Cow::Owned(
        wrong
            .added
            .iter()
            .map(|(t, h)| (*t, h.wrapping_add(1)))
            .collect(),
    );
    assert!(!matches_hashed(&stack, &wrong, &mut cache));
    assert!(matches_hashed(
        &ItemStack::EMPTY,
        &HashedStackRef::default(),
        &mut cache
    ));

    // Every modelled default value hashes.
    for (id, ty, value) in every_default() {
        if ty.is_modelled()
            && !matches!(value, ComponentValue::Text(ref t) if matches!(**t, Text::Raw(_)))
        {
            assert!(component_hash(ty, &value).is_some(), "{id} {ty}");
        }
    }
}

#[test]
fn slot_lists_keep_undecodable_entries() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let good = Compound::new()
        .with("Slot", Tag::Byte(0))
        .with("id", "minecraft:stone")
        .with("count", Tag::Int(3));
    let unknown_item = Compound::new()
        .with("Slot", Tag::Byte(1))
        .with("id", "minecraft:not_an_item")
        .with("count", Tag::Int(1));
    let unmodelled = Compound::new()
        .with("Slot", Tag::Byte(2))
        .with("id", "minecraft:apple")
        .with("count", Tag::Int(2))
        .with(
            "components",
            // A block predicate with item sub-predicates, which Plank does not model.
            Compound::new().with(
                "minecraft:can_break",
                Compound::new().with(
                    "predicates",
                    Compound::new().with("minecraft:damage", Compound::new()),
                ),
            ),
        );
    let out_of_range = Compound::new()
        .with("Slot", Tag::Byte(9))
        .with("id", "minecraft:stone")
        .with("count", Tag::Int(1));
    let list = vec![
        Tag::Compound(good),
        Tag::Compound(unknown_item.clone()),
        Tag::Compound(unmodelled.clone()),
        Tag::Compound(out_of_range),
    ];
    let (slots, locked) = decode_slot_list(&list, 4);
    assert_eq!(locked, 2);
    assert_eq!(slots[0], ItemSlot::Stack(ItemStack::of(item("stone"), 3)));
    assert!(slots[1].is_locked());
    assert!(slots[2].is_locked());
    assert!(slots[3].is_empty());
    // The client sees the bare item, or nothing for an unknown id.
    assert_eq!(slots[1].client_view(), ItemStack::EMPTY);
    assert_eq!(slots[2].client_view(), ItemStack::of(item("apple"), 2));
    // Locked entries are written back unchanged.
    let encoded = encode_slot_list(&slots).unwrap_or_default();
    assert_eq!(encoded[0], list[0]);
    assert_eq!(encoded[1], Tag::Compound(unknown_item));
    assert_eq!(encoded[2], Tag::Compound(unmodelled));
    assert_eq!(encoded.len(), 3);

    // An item 26.4 added is unknown to a 26.3 session: its slot stays locked and is written
    // back, so a world opened in 26.3 mode loses nothing (the official server drops it).
    let only_26_4 = Compound::new()
        .with("Slot", Tag::Byte(0))
        .with("id", "minecraft:ice_ball")
        .with("count", Tag::Int(1));
    let list = vec![Tag::Compound(only_26_4.clone())];
    plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
        let (slots, locked) = decode_slot_list(&list, 1);
        assert_eq!(locked, 1);
        assert!(slots[0].is_locked());
        assert_eq!(
            encode_slot_list(&slots).unwrap_or_default(),
            vec![Tag::Compound(only_26_4.clone())]
        );
        // A 26.3 client is not shown an item its version does not know.
        assert_eq!(slots[0].client_view(), ItemStack::EMPTY);
    });
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let (slots, locked) = decode_slot_list(&list, 1);
        assert_eq!(locked, 0);
        assert_eq!(
            slots[0],
            ItemSlot::Stack(ItemStack::of(item("ice_ball"), 1))
        );
    });
}

/// The NBT of a stack whose silent break sound sits at the top, inside a container and inside
/// an equippable (the 26.3 persistent form is the name everywhere).
fn silent_sound_stack_nbt() -> Compound {
    let silence = plank_data::translation::SILENT_SOUND;
    let nested = Compound::new().with("id", "minecraft:goat_horn").with(
        "components",
        Compound::new().with("minecraft:break_sound", silence),
    );
    Compound::new()
        .with("id", "minecraft:shulker_box")
        .with("count", Tag::Int(1))
        .with(
            "components",
            Compound::new()
                .with("minecraft:break_sound", silence)
                .with(
                    "minecraft:container",
                    Tag::List(vec![Tag::Compound(
                        Compound::new()
                            .with("slot", Tag::Int(0))
                            .with("item", Tag::Compound(nested)),
                    )]),
                )
                .with(
                    "minecraft:equippable",
                    Compound::new()
                        .with("slot", "chest")
                        .with("equip_sound", silence),
                ),
        )
}

#[test]
fn a_26_3_nbt_stack_with_the_silent_sound_is_unchanged() {
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
        let compound = silent_sound_stack_nbt();
        let stack = ItemStack::from_nbt(&compound).unwrap_or_else(|e| panic!("load: {e}"));
        assert_eq!(stack.to_nbt().unwrap_or_default(), compound);
    });
}

#[test]
fn a_26_3_client_hashes_the_silent_sound_inside_nested_components() {
    use plank_items::ItemStackTemplate;
    use plank_items::components::container::ContainerContents;
    use plank_items::components::equippable::{EquipmentSlot, Equippable};
    use plank_items::components::records::SoundEventDirect;
    use plank_items::registry::{Holder, SoundEvents};
    use plank_types::Identifier;
    plank_mojang::testing::install_registries().expect("official server jar");

    plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
        let silence = plank_data::translation::SILENT_SOUND;
        let direct = || {
            Holder::<SoundEvents, SoundEventDirect>::Direct(Box::new(SoundEventDirect {
                sound_id: Identifier::parse(silence).unwrap(),
                range: None,
            }))
        };

        // A stack whose silence sits at the top, inside a container and inside an equippable.
        let mut nested_patch = ComponentPatch::new();
        nested_patch.set(
            ComponentType::BREAK_SOUND,
            ComponentValue::Sound(Arc::new(direct())),
        );
        let mut patch = ComponentPatch::new();
        patch.set(
            ComponentType::BREAK_SOUND,
            ComponentValue::Sound(Arc::new(direct())),
        );
        patch.set(
            ComponentType::CONTAINER,
            ComponentValue::Container(Arc::new(ContainerContents {
                items: vec![Some(ItemStackTemplate {
                    item: item("goat_horn"),
                    count: 1,
                    patch: nested_patch,
                })],
            })),
        );
        patch.set(
            ComponentType::EQUIPPABLE,
            ComponentValue::Equippable(Arc::new(Equippable {
                slot: EquipmentSlot::Chest,
                equip_sound: Some(direct()),
                asset_id: None,
                camera_overlay: None,
                allowed_entities: None,
                dispensable: true,
                swappable: true,
                damage_on_hurt: true,
                equip_on_interact: false,
                can_be_sheared: false,
                shearing_sound: None,
            })),
        );
        let stack = ItemStack::new(item("shulker_box"), 1, patch);

        // What the 26.3 client hashes: every persistent form with the silence as its name.
        let ops = HashOps;
        let silence_hash = ops.create_string(silence);
        let nested_item = ops.create_map(vec![
            ("id".into(), ops.create_string("minecraft:goat_horn")),
            (
                "components".into(),
                ops.create_map(vec![("minecraft:break_sound".into(), silence_hash)]),
            ),
        ]);
        let slot = ops.create_map(vec![
            ("slot".into(), ops.create_int(0)),
            ("item".into(), nested_item),
        ]);
        let hashed = HashedStackRef {
            item: i32::from(stack.item().raw()),
            count: stack.count(),
            added: Cow::Owned(vec![
                (
                    i32::from(ComponentType::BREAK_SOUND.raw()),
                    silence_hash.cast_signed(),
                ),
                (
                    i32::from(ComponentType::CONTAINER.raw()),
                    ops.create_list(vec![slot]).cast_signed(),
                ),
                (
                    i32::from(ComponentType::EQUIPPABLE.raw()),
                    ops.create_map(vec![
                        ("slot".into(), ops.create_string("chest")),
                        ("equip_sound".into(), silence_hash),
                    ])
                    .cast_signed(),
                ),
            ]),
            removed: Cow::Owned(Vec::new()),
        };

        let mut cache = HashCache::new();
        assert!(matches_hashed(&stack, &hashed, &mut cache));
    });
}

#[test]
fn component_names_follow_the_running_version() {
    use serde_json::json;
    plank_mojang::testing::install_registries().expect("official server jar");

    // Entries 26.4 added (26.3's own registries do not have them).
    let item_added = "minecraft:ice_ball";
    let sound_added = "minecraft:entity.chicken_picky.step";
    let song_added = "minecraft:flurry";

    plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
        assert!(ItemId::decode(&JsonOps, &json!(item_added)).is_err());
        assert!(
            ComponentValue::decode(ComponentType::BREAK_SOUND, &JsonOps, &json!(sound_added))
                .is_err()
        );
        assert!(
            ComponentValue::decode(
                ComponentType::JUKEBOX_PLAYABLE,
                &JsonOps,
                &json!(song_added)
            )
            .is_err()
        );
        // A shared name is still known in both versions.
        assert!(ItemId::decode(&JsonOps, &json!("minecraft:stone")).is_ok());
    });
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        assert!(ItemId::decode(&JsonOps, &json!(item_added)).is_ok());
        assert!(
            ComponentValue::decode(ComponentType::BREAK_SOUND, &JsonOps, &json!(sound_added))
                .is_ok()
        );
        assert!(
            ComponentValue::decode(
                ComponentType::JUKEBOX_PLAYABLE,
                &JsonOps,
                &json!(song_added)
            )
            .is_ok()
        );
    });
}

/// A sword with a name, lore, enchantments, damage, custom data and a removed component.
fn sample_stack() -> ItemStack {
    let mut patch = ComponentPatch::new();
    patch.set(
        ComponentType::CUSTOM_NAME,
        ComponentValue::Text(Arc::new(Text::Component(
            TextComponent::text("Edge").color(plank_types::text::TextColor::Rgb(0x12_3456)),
        ))),
    );
    patch.set(
        ComponentType::LORE,
        ComponentValue::Lore(Arc::new(vec![Text::literal("one"), Text::literal("two")])),
    );
    let enchantments = <plank_items::components::records::Enchantments as Codec>::decode(
        &JsonOps,
        &serde_json::json!({"minecraft:sharpness": 5, "minecraft:unbreaking": 3}),
    )
    .unwrap_or_default();
    assert_eq!(enchantments.levels.len(), 2);
    patch.set(
        ComponentType::ENCHANTMENTS,
        ComponentValue::Enchantments(Arc::new(enchantments)),
    );
    patch.set(ComponentType::DAMAGE, ComponentValue::Int(17));
    patch.set(ComponentType::UNBREAKABLE, ComponentValue::Unit);
    patch.set(
        ComponentType::CUSTOM_DATA,
        ComponentValue::Nbt(Arc::new(plank_items::components::nbt::CustomData(
            Compound::new()
                .with("flag", Tag::Byte(1))
                .with("list", Tag::IntArray(vec![1, 2])),
        ))),
    );
    patch.remove(ComponentType::TOOLTIP_DISPLAY);
    ItemStack::new(item("diamond_sword"), 1, patch)
}

/// Splits a stack's patch into the delimited structure a protocol decoder produces.
fn delimited_parts(stack: &ItemStack) -> (Vec<(i32, Vec<u8>)>, Vec<i32>) {
    let mut bytes = Vec::new();
    assert!(
        stack
            .patch()
            .write_delimited(&mut Writer::new(&mut bytes))
            .is_ok()
    );
    let mut r = Reader::new(&bytes);
    let added = r.length().unwrap_or(0);
    let removed = r.length().unwrap_or(0);
    let mut out = (Vec::new(), Vec::new());
    for _ in 0..added {
        let ty = r.var_int().unwrap_or(-1);
        let len = r.length().unwrap_or(0);
        out.0.push((ty, r.bytes(len).unwrap_or_default().to_vec()));
    }
    for _ in 0..removed {
        out.1.push(r.var_int().unwrap_or(-1));
    }
    out
}
