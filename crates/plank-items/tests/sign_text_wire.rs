//! The wire form of the sign text item components (`sign_text_front`, `sign_text_back`):
//! `SignText.STREAM_CODEC` writes `messages` and the optional `filtered_messages` as fixed-size
//! lists of four texts with no count, then the colour and the glowing flag, in 26.3 and 26.4.
//! The expected bytes come from that rule (an empty text is `08 00 00`, a network NBT string of
//! length 0; the colour is a `VarInt`, black is 15), not from the writer's own output.

#![allow(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use plank_items::components::records::SignText;
use plank_items::components::scalar::DyeColor;
use plank_items::components::text::Text;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::wire::{Reader, Wire, Writer};

fn bytes_of(sign: &SignText) -> Vec<u8> {
    let mut out = Vec::new();
    sign.write(&mut Writer::new(&mut out)).unwrap();
    out
}

fn read(input: &[u8]) -> SignText {
    let mut r = Reader::new(input);
    let sign = SignText::read(&mut r).unwrap();
    // Nothing is left over: writing it again gives the same bytes.
    assert_eq!(bytes_of(&sign), input);
    sign
}

fn lines(texts: [&str; 4]) -> Vec<Text> {
    texts.iter().map(|t| Text::literal(*t)).collect()
}

fn line_bytes(texts: [&str; 4]) -> Vec<u8> {
    let mut out = Vec::new();
    for text in texts {
        out.extend([0x08, 0x00, u8::try_from(text.len()).unwrap()]);
        out.extend(text.bytes());
    }
    out
}

#[test]
fn an_empty_text_is_four_empty_strings_and_no_count() {
    let sign = SignText {
        messages: lines(["", "", "", ""]),
        filtered_messages: None,
        color: DyeColor::Black,
        has_glowing_text: false,
    };
    let expected = [
        0x08, 0x00, 0x00, 0x08, 0x00, 0x00, 0x08, 0x00, 0x00, 0x08, 0x00, 0x00, // four texts
        0x00, // no filtered lines
        0x0f, // black
        0x00, // not glowing
    ];
    assert_eq!(bytes_of(&sign), expected);
    assert_eq!(read(&expected), sign);
}

#[test]
fn four_different_lines() {
    let sign = SignText {
        messages: lines(["a", "bb", "ccc", "dddd"]),
        filtered_messages: None,
        color: DyeColor::Red,
        has_glowing_text: true,
    };
    let mut expected = line_bytes(["a", "bb", "ccc", "dddd"]);
    expected.extend([0x00, 0x0e, 0x01]); // red is 14
    assert_eq!(bytes_of(&sign), expected);
    assert_eq!(read(&expected), sign);
}

#[test]
fn filtered_lines_follow_a_presence_flag_and_no_count() {
    let sign = SignText {
        messages: lines(["a", "b", "c", "d"]),
        filtered_messages: Some(lines(["w", "x", "y", "z"])),
        color: DyeColor::Black,
        has_glowing_text: false,
    };
    let mut expected = line_bytes(["a", "b", "c", "d"]);
    expected.push(0x01);
    expected.extend(line_bytes(["w", "x", "y", "z"]));
    expected.extend([0x0f, 0x00]);
    assert_eq!(bytes_of(&sign), expected);
    assert_eq!(read(&expected), sign);
}

#[test]
fn a_list_of_another_size_does_not_write_and_a_short_read_fails() {
    let mut sign = SignText {
        messages: lines(["a", "b", "c", "d"]),
        filtered_messages: None,
        color: DyeColor::Black,
        has_glowing_text: false,
    };
    sign.messages.pop();
    let mut out = Vec::new();
    assert!(sign.write(&mut Writer::new(&mut out)).is_err());
    // Three texts and the tail: the fourth text reads the flag bytes and fails or misreads.
    let mut short = line_bytes(["a", "b", "c", ""]);
    short.truncate(short.len() - 3);
    assert!(SignText::read(&mut Reader::new(&short)).is_err());
}

/// An empty sign text as the official codec writes it, read and written through the component
/// codec (the test of worker B, `dca9a465` on `audit/packets-mv-core` from `audit/packets-mv-core`).
const EMPTY: &[u8] = b"\x08\0\0\x08\0\0\x08\0\0\x08\0\0\x00\x0f\x00";

#[test]
fn sign_text_component_has_no_line_count() {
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
