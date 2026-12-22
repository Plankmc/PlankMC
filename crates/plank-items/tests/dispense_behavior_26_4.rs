//! The wire form of the 26.4 component `dispense_behavior`.

#![allow(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use plank_items::components::{ComponentType, ComponentValue};
use plank_items::ops::JsonOps;
use plank_items::slot::ItemSlot;
use plank_items::wire::{Reader, Writer};
use plank_nbt::{Compound, Tag};

/// The value every plain item has, as the official 26.4 stream codec writes it: 26.4 gives the
/// component only a persistent codec, so it travels as network NBT (here a string tag).
/// `cargo xtask packet-oracle --serverbound --version 26.4` writes these bytes to
/// `components-vanilla.tsv`, after the component's id (45).
const DEFAULT: &[u8] = b"\x08\x00\x11minecraft:default";

#[test]
fn dispense_behavior_travels_as_nbt() {
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut reader = Reader::new(DEFAULT);
        let value = ComponentValue::read_wire(ComponentType::DISPENSE_BEHAVIOR, &mut reader)
            .unwrap_or_else(|error| panic!("the official bytes do not decode: {error}"));
        assert!(reader.is_empty(), "{value:?} leaves bytes over");
        let mut bytes = Vec::new();
        value
            .write_wire(
                ComponentType::DISPENSE_BEHAVIOR,
                &mut Writer::new(&mut bytes),
            )
            .unwrap();
        assert_eq!(bytes, DEFAULT);
    });
}

/// The inline form on the wire: a list of typed behavior compounds (the persistent
/// codec's list, carried as network NBT like the reference above).
fn inline_drop_item_bytes() -> Vec<u8> {
    let mut bytes = vec![0x09, 0x0A, 0, 0, 0, 1];
    bytes.extend([0x08, 0, 4]);
    bytes.extend(b"type");
    bytes.extend([0, 19]);
    bytes.extend(b"minecraft:drop_item");
    bytes.push(0x00);
    bytes
}

#[test]
fn an_inline_dispense_behavior_list_travels_as_nbt() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let expected = inline_drop_item_bytes();
        let mut reader = Reader::new(&expected);
        let value = ComponentValue::read_wire(ComponentType::DISPENSE_BEHAVIOR, &mut reader)
            .unwrap_or_else(|error| panic!("the inline official bytes do not decode: {error}"));
        assert!(reader.is_empty(), "{value:?} leaves bytes over");
        let mut bytes = Vec::new();
        value
            .write_wire(
                ComponentType::DISPENSE_BEHAVIOR,
                &mut Writer::new(&mut bytes),
            )
            .unwrap();
        assert_eq!(bytes, expected);
    });
}

#[test]
fn inline_dispense_behaviors_round_trip_in_json() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let inline = serde_json::json!([
        {
            "type": "minecraft:shoot_projectile",
            "offset": [0.0, 0.1, 0.0],
            "scale": 0.5,
            "uncertainty": 6.0,
            "power": 1.1,
            "sound": {
                "sound": "minecraft:entity.firework_rocket.launch",
                "volume": 1.0,
                "pitch": {"type": "minecraft:trapezoid", "min": 0.8, "max": 1.2, "plateau": 0.0}
            }
        },
        {"type": "minecraft:drop_item"},
        {"type": "minecraft:transform_block", "transformer": "minecraft:honeycomb"}
    ]);
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let value = ComponentValue::decode(ComponentType::DISPENSE_BEHAVIOR, &JsonOps, &inline)
            .unwrap_or_else(|error| panic!("the inline behaviors do not decode: {error}"));
        let encoded = value
            .encode(ComponentType::DISPENSE_BEHAVIOR, &JsonOps)
            .unwrap();
        assert_eq!(encoded, inline);
    });
}

#[test]
fn invalid_inline_dispense_behaviors_are_refused() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let ty = ComponentType::DISPENSE_BEHAVIOR;
    // In a 26.4 context, so each refusal is for the reason named, not the version gate.
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let unknown_type = serde_json::json!([{"type": "minecraft:nope"}]);
        assert!(ComponentValue::decode(ty, &JsonOps, &unknown_type).is_err());
        let out_of_range = serde_json::json!([{
            "type": "minecraft:shoot_projectile",
            "offset": [0.0, 0.0, 0.0],
            "scale": 1.0,
            "uncertainty": 129.0,
            "power": 1.0
        }]);
        assert!(ComponentValue::decode(ty, &JsonOps, &out_of_range).is_err());
        let bad_provider = serde_json::json!([{
            "type": "minecraft:shoot_projectile",
            "offset": [0.0, 0.0, 0.0],
            "scale": 1.0,
            "uncertainty": 6.0,
            "power": 1.0,
            "sound": {
                "sound": "minecraft:entity.firework_rocket.launch",
                "volume": {"type": "minecraft:uniform", "min_inclusive": 2.0, "max_exclusive": 1.0},
                "pitch": 1.0
            }
        }]);
        assert!(ComponentValue::decode(ty, &JsonOps, &bad_provider).is_err());
        // A reference must name an entry of the registry.
        let unknown_ref = serde_json::json!("minecraft:no_such_behavior");
        assert!(ComponentValue::decode(ty, &JsonOps, &unknown_ref).is_err());
        let known_ref = serde_json::json!("minecraft:brush");
        let value = ComponentValue::decode(ty, &JsonOps, &known_ref).unwrap();
        assert_eq!(value.encode(ty, &JsonOps).unwrap(), known_ref);
    });
}

#[test]
fn a_saved_stack_with_an_inline_dispense_behavior_loads_unlocked() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let behavior = Compound::new().with("type", "minecraft:drop_item");
    let components = Compound::new().with(
        "minecraft:dispense_behavior",
        Tag::List(vec![Tag::Compound(behavior)]),
    );
    let stack_nbt = Compound::new()
        .with("id", "minecraft:arrow")
        .with("count", Tag::Int(1))
        .with("components", components);
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let slot = ItemSlot::from_nbt(&stack_nbt);
        assert!(
            matches!(slot, ItemSlot::Stack(_)),
            "the inline behavior locked the slot: {slot:?}"
        );
        assert_eq!(slot.to_nbt().unwrap(), Some(stack_nbt.clone()));
    });
}
