//! The wire form of the 26.4 component `dispense_behavior`.

#![allow(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use plank_items::components::{ComponentType, ComponentValue};
use plank_items::wire::{Reader, Writer};

/// The value every plain item has, as the official 26.4 stream codec writes it: 26.4 gives the
/// component only a persistent codec, so it travels as network NBT (here a string tag).
/// `cargo xtask packet-oracle --serverbound --version 26.4` writes these bytes to
/// `components-vanilla.tsv`, after the component's id (45).
const DEFAULT: &[u8] = b"\x08\x00\x11minecraft:default";

#[test]
fn dispense_behavior_travels_as_nbt() {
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
}
