//! The wire form of the sign text components (`sign_text_front`, `sign_text_back`).

#![allow(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use plank_items::components::{ComponentType, ComponentValue};
use plank_items::wire::{Reader, Writer};

/// An empty sign text as the official codec writes it: four empty lines (an NBT string each), no
/// filtered lines, black, not glowing. The list of lines has a fixed size, so no count is sent
/// (`SignText.STREAM_CODEC`, the same in 26.3 and 26.4).
/// `cargo xtask packet-oracle --serverbound --version 26.4` writes these bytes to
/// `components-vanilla.tsv` for `minecraft:oak_sign`, after the component's id.
const EMPTY: &[u8] = b"\x08\0\0\x08\0\0\x08\0\0\x08\0\0\x00\x0f\x00";

#[test]
fn sign_text_has_no_line_count() {
    let mut reader = Reader::new(EMPTY);
    let value = ComponentValue::read_wire(ComponentType::SIGN_TEXT_FRONT, &mut reader)
        .unwrap_or_else(|error| panic!("the official bytes do not decode: {error}"));
    assert!(reader.is_empty(), "{value:?} leaves bytes over");
    let mut bytes = Vec::new();
    value
        .write_wire(ComponentType::SIGN_TEXT_FRONT, &mut Writer::new(&mut bytes))
        .unwrap();
    assert_eq!(bytes, EMPTY);
}
