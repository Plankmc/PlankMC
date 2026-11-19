//! Component hash vectors (D18).
//!
//! The hashes the client sends in `container_click` are CRC32C over a type-tagged encoding of
//! each component's persistent form (`plank_items::hash`). The first part of this file builds
//! the expected hashes *by hand* from raw CRC32C inputs, independently of `HashOps`, so the
//! component schemas are checked to produce the right shapes (a boolean is a boolean, not a
//! byte; default fields are left out; enums and holders are strings; UUIDs are int arrays).
//!
//! The second part is the place for vectors captured from a real client (wave W2-X, open item
//! O1): each entry is a component value and the hash the client computed for it.

use std::sync::Arc;

use plank_items::components::text::Text;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::hash::{component_hash, crc32c};
use plank_items::ops::JsonOps;
use plank_types::TextComponent;
use plank_types::text::Content;
use serde_json::json;

// =============================================================================================
// Hand-computed primitives (no `HashOps`)
// =============================================================================================

fn tagged(tag: u8, payload: &[u8]) -> u32 {
    let mut bytes = vec![tag];
    bytes.extend_from_slice(payload);
    crc32c(&bytes)
}

fn byte(v: i8) -> u32 {
    tagged(6, &v.to_le_bytes())
}

fn int(v: i32) -> u32 {
    tagged(8, &v.to_le_bytes())
}

fn float(v: f32) -> u32 {
    tagged(10, &v.to_bits().to_le_bytes())
}

fn double(v: f64) -> u32 {
    tagged(11, &v.to_bits().to_le_bytes())
}

fn boolean(v: bool) -> u32 {
    tagged(13, &[u8::from(v)])
}

fn string(s: &str) -> u32 {
    let units: Vec<u16> = s.encode_utf16().collect();
    let len = i32::try_from(units.len()).unwrap_or(i32::MAX);
    let mut payload = len.to_le_bytes().to_vec();
    for unit in units {
        payload.extend(unit.to_le_bytes());
    }
    tagged(12, &payload)
}

fn int_array(values: &[i32]) -> u32 {
    let mut bytes = vec![16];
    for v in values {
        bytes.extend(v.to_le_bytes());
    }
    bytes.push(17);
    crc32c(&bytes)
}

fn list(items: &[u32]) -> u32 {
    let mut bytes = vec![4];
    for item in items {
        bytes.extend(item.to_le_bytes());
    }
    bytes.push(5);
    crc32c(&bytes)
}

fn map(entries: &[(&str, u32)]) -> u32 {
    let mut pairs: Vec<(u32, u32)> = entries.iter().map(|(k, v)| (string(k), *v)).collect();
    pairs.sort_unstable();
    let mut bytes = vec![2];
    for (k, v) in pairs {
        bytes.extend(k.to_le_bytes());
        bytes.extend(v.to_le_bytes());
    }
    bytes.push(3);
    crc32c(&bytes)
}

/// The hash Plank computes for a component given in its JSON form.
fn plank_hash(name: &str, value: &serde_json::Value) -> Option<u32> {
    let ty = ComponentType::from_name(name)?;
    let decoded = ComponentValue::decode(ty, &JsonOps, value).ok()?;
    component_hash(ty, &decoded).map(i32::cast_unsigned)
}

fn assert_hash(name: &str, value: &serde_json::Value, expected: u32) {
    assert_eq!(plank_hash(name, value), Some(expected), "{name} {value}");
}

#[test]
fn records_hash_present_fields_only() {
    // `weapon` with every field at its default is an empty map.
    assert_hash("weapon", &json!({}), map(&[]));
    assert_hash(
        "weapon",
        &json!({"item_damage_per_attack": 2}),
        map(&[("item_damage_per_attack", int(2))]),
    );
    // `food`: `can_always_eat` is a boolean (`0D`), not a byte.
    assert_hash(
        "food",
        &json!({"nutrition": 4, "saturation": 2.4, "can_always_eat": true}),
        map(&[
            ("nutrition", int(4)),
            ("saturation", float(2.4)),
            ("can_always_eat", boolean(true)),
        ]),
    );
    // `use_remainder`: an item template with a count of 1 has only its id.
    assert_hash(
        "use_remainder",
        &json!({"id": "minecraft:bowl"}),
        map(&[("id", string("minecraft:bowl"))]),
    );
    // `fireworks`: colors are a list of ints, not an int array.
    assert_hash(
        "firework_explosion",
        &json!({"shape": "star", "colors": [1, 2]}),
        map(&[
            ("shape", string("star")),
            ("colors", list(&[int(1), int(2)])),
        ]),
    );
}

#[test]
fn nested_values_hash_bottom_up() {
    // An attribute modifier: holder and enum as strings, the amount a double.
    let entry = map(&[
        ("type", string("minecraft:armor")),
        ("id", string("minecraft:armor.helmet")),
        ("amount", double(2.0)),
        ("operation", string("add_value")),
        ("slot", string("head")),
    ]);
    assert_hash(
        "attribute_modifiers",
        &json!([{"type": "minecraft:armor", "id": "minecraft:armor.helmet", "amount": 2.0,
                 "operation": "add_value", "slot": "head"}]),
        list(&[entry]),
    );
    // A potion given as a bare id is hashed as the full record.
    assert_hash(
        "potion_contents",
        &json!("minecraft:swiftness"),
        map(&[("potion", string("minecraft:swiftness"))]),
    );
    // Status effects always carry `show_icon`.
    let effect = map(&[
        ("id", string("minecraft:speed")),
        ("duration", int(100)),
        ("show_icon", boolean(true)),
    ]);
    assert_hash(
        "potion_contents",
        &json!({"custom_effects": [{"id": "minecraft:speed", "duration": 100}]}),
        map(&[("custom_effects", list(&[effect]))]),
    );
    // An effect's amplifier is an unsigned byte (`06`), the custom color an int: the stack of
    // the differential's `potion_contents custom` row.
    let effect = map(&[
        ("id", string("minecraft:speed")),
        ("amplifier", byte(1)),
        ("duration", int(200)),
        ("show_icon", boolean(true)),
    ]);
    assert_hash(
        "potion_contents",
        &json!({"custom_color": 255, "custom_effects": [
            {"id": "minecraft:speed", "amplifier": 1, "duration": 200}
        ]}),
        map(&[
            ("custom_color", int(255)),
            ("custom_effects", list(&[effect])),
        ]),
    );
    // An amplifier above 127 is the same byte read unsigned.
    let effect = map(&[
        ("id", string("minecraft:haste")),
        ("amplifier", byte(-56)),
        ("show_icon", boolean(true)),
    ]);
    assert_hash(
        "potion_contents",
        &json!({"custom_effects": [{"id": "minecraft:haste", "amplifier": 200}]}),
        map(&[("custom_effects", list(&[effect]))]),
    );
    // `fireworks`: the flight duration is an unsigned byte too.
    assert_hash(
        "fireworks",
        &json!({"flight_duration": 2, "explosions": [{"shape": "star", "colors": [16_711_680]}]}),
        map(&[
            ("flight_duration", byte(2)),
            (
                "explosions",
                list(&[map(&[
                    ("shape", string("star")),
                    ("colors", list(&[int(16_711_680)])),
                ])]),
            ),
        ]),
    );
    assert_hash("fireworks", &json!({}), map(&[]));
    // A profile's UUID is an int array.
    assert_hash(
        "profile",
        &json!({"id": [1, 2, 3, 4], "name": "Notch"}),
        map(&[("id", int_array(&[1, 2, 3, 4])), ("name", string("Notch"))]),
    );
    // A single block predicate is written bare; NBT predicates are SNBT strings.
    assert_hash(
        "can_break",
        &json!({"blocks": "minecraft:stone", "nbt": {"a": 1}}),
        map(&[
            ("blocks", string("minecraft:stone")),
            ("nbt", string("{a:1}")),
        ]),
    );
}

#[test]
fn text_values_hash_every_content_type() {
    // Plain text is a bare string.
    let plain = ComponentValue::Text(Arc::new(Text::literal("Edge")));
    assert_eq!(
        component_hash(ComponentType::CUSTOM_NAME, &plain).map(i32::cast_unsigned),
        Some(string("Edge"))
    );
    // A keybind with a style flag.
    let keybind = TextComponent {
        content: Content::Keybind("key.jump".into()),
        ..TextComponent::default()
    };
    let mut keybind = keybind;
    keybind.style.bold = Some(true);
    let value = ComponentValue::Text(Arc::new(Text::Component(keybind)));
    assert_eq!(
        component_hash(ComponentType::ITEM_NAME, &value).map(i32::cast_unsigned),
        Some(map(&[
            ("keybind", string("key.jump")),
            ("bold", boolean(true))
        ]))
    );
    // Lore with a score and a font.
    assert_hash(
        "lore",
        &json!([{"score": {"name": "*", "objective": "kills"}, "font": "minecraft:alt"}]),
        list(&[map(&[
            (
                "score",
                map(&[("name", string("*")), ("objective", string("kills"))]),
            ),
            ("font", string("minecraft:alt")),
        ])]),
    );
    // A written book page with a `show_item` hover: the item's components hash through their
    // own schema (`unbreakable` is an empty map, `damage` an int).
    let hover = map(&[
        ("action", string("show_item")),
        ("id", string("minecraft:diamond_sword")),
        (
            "components",
            map(&[
                ("minecraft:damage", int(3)),
                ("minecraft:unbreakable", map(&[])),
            ]),
        ),
    ]);
    assert_hash(
        "written_book_content",
        &json!({"title": "T", "author": "A", "pages": [{"text": "p", "hover_event": {
            "action": "show_item", "id": "minecraft:diamond_sword",
            "components": {"minecraft:damage": 3, "minecraft:unbreakable": {}}
        }}]}),
        map(&[
            ("title", map(&[("raw", string("T"))])),
            ("author", string("A")),
            (
                "pages",
                list(&[map(&[(
                    "raw",
                    map(&[("text", string("p")), ("hover_event", hover)]),
                )])]),
            ),
        ]),
    );
}

// =============================================================================================
// Client vectors (W2-X / O1)
// =============================================================================================

/// Hashes captured from a vanilla 26.3 client: `(component id, value as JSON, hash)`.
///
/// TO FILL (wave W2-X, open item O1): run the capture in
/// `crates/plank-testkit/tests/paper_m7.rs`, which clicks stacks carrying these components in a
/// container and records the hashed stacks the client sends; paste one row per component here.
/// Every row must match Plank's hash; the hand-computed vectors above only pin the encoding
/// shapes.
const CLIENT_VECTORS: &[(&str, &str, i32)] = &[];

#[test]
fn client_captured_vectors_match() {
    for (name, value, expected) in CLIENT_VECTORS {
        let value: serde_json::Value =
            serde_json::from_str(value).unwrap_or_else(|e| panic!("{name}: bad JSON: {e}"));
        assert_eq!(
            plank_hash(name, &value).map(u32::cast_signed),
            Some(*expected),
            "{name} {value}"
        );
    }
}
