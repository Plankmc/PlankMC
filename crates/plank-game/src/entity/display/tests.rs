use plank_data::GameVersion;
use plank_data::game_data::with_version;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;
use plank_types::text::TextComponent;

use super::{BILLBOARDS, Brightness, Content, Display, FLAG_ALIGN_LEFT, FLAG_ALIGN_RIGHT};
use crate::entity::EntityBase;
use crate::entity::data::{DataValue, float_bytes};
use crate::entity::transformation::{Quaternion, Transformation};
use crate::entity::types;

const TYPES: [&str; 3] = [
    "minecraft:block_display",
    "minecraft:item_display",
    "minecraft:text_display",
];

const COMMON_SAVED: [&str; 10] = [
    "transformation",
    "billboard",
    "interpolation_duration",
    "teleport_duration",
    "view_range",
    "shadow_radius",
    "shadow_strength",
    "width",
    "height",
    "glow_color_override",
];

fn base_of(name: &str) -> EntityBase {
    let type_id = types::type_id(name).unwrap();
    EntityBase::new(1, 0, type_id, Vec3::new(0.0, 64.0, 0.0), 0.0, 0.0)
}

fn loaded(name: &str, stored: &Compound) -> Display {
    // Item stacks are read against the registries of the running version.
    plank_mojang::testing::install_registries().unwrap();
    let mut display = Display::of_type(name).unwrap();
    display.read(stored);
    display.resolve_text(|tag| tag.as_str().map(TextComponent::text));
    display
}

fn saved(display: &Display) -> Compound {
    let mut out = Compound::new();
    display.write(&mut out);
    out
}

fn keys(compound: &Compound) -> Vec<&str> {
    compound.iter().map(|(key, _)| key).collect()
}

/// The dirty values of `base`, packed as an update packet takes them.
fn packed(base: &mut EntityBase) -> Vec<(u8, DataValue)> {
    base.data.pack_dirty_typed(base.type_id)
}

fn indices(values: &[(u8, DataValue)]) -> Vec<u8> {
    values.iter().map(|(index, _)| *index).collect()
}

fn text(value: &str) -> Tag {
    Tag::String(value.to_owned())
}

fn item(id: &str) -> Compound {
    Compound::new().with("id", id).with("count", 1)
}

#[test]
fn a_new_display_saves_every_default_in_order() {
    let kinds: [&[&str]; 3] = [
        &["block_state"],
        &["item_display"],
        &[
            "text",
            "line_width",
            "background",
            "text_opacity",
            "shadow",
            "see_through",
            "default_background",
            "alignment",
        ],
    ];
    for (name, own) in TYPES.into_iter().zip(kinds) {
        let display = loaded(name, &Compound::new());
        assert_eq!(display, Display::of_type(name).unwrap(), "{name}");
        let out = saved(&display);
        assert_eq!(keys(&out), [&COMMON_SAVED[..], own].concat(), "{name}");
        assert_eq!(loaded(name, &out), display);
        assert_eq!(out.string("billboard"), Some("fixed"));
    }
    let out = saved(&Display::of_type("minecraft:text_display").unwrap());
    assert_eq!(out.string("text"), Some(""));
    assert_eq!(out.int("line_width"), Some(200));
    assert_eq!(out.int("background"), Some(0x4000_0000));
    assert_eq!(out.get("text_opacity"), Some(&Tag::Byte(-1)));
    assert_eq!(out.get("shadow"), Some(&Tag::Byte(0)));
    assert_eq!(out.string("alignment"), Some("center"));
    assert!(Display::of_type("minecraft:pig").is_none());
}

#[test]
fn every_common_key_loads_and_saves() {
    let transformation = Transformation {
        translation: [1.0, 2.0, 3.0],
        left_rotation: Quaternion::new(1.0, 0.0, 0.0, 0.0),
        scale: [2.0, 2.0, 2.0],
        right_rotation: Quaternion::new(0.0, 1.0, 0.0, 0.0),
    };
    let stored = Compound::new()
        .with("transformation", transformation.encode())
        .with("billboard", text("center"))
        .with("interpolation_duration", -5)
        .with("start_interpolation", 7)
        .with("teleport_duration", 100)
        .with("view_range", Tag::Double(2.5))
        .with("shadow_radius", 3)
        .with("shadow_strength", Tag::Float(0.25))
        .with("width", Tag::Float(4.0))
        .with("height", Tag::Float(5.0))
        .with("glow_color_override", 0x00ff_0000)
        .with(
            "brightness",
            Compound::new().with("block", 3).with("sky", 15),
        );
    let display = loaded("minecraft:block_display", &stored);
    assert_eq!(display.transformation, transformation);
    assert_eq!(display.billboard, 3);
    assert_eq!(display.interpolation_duration, -5);
    assert_eq!(display.start_interpolation, 7);
    assert_eq!(display.teleport_duration, 59);
    assert_eq!(display.brightness, Some(Brightness { block: 3, sky: 15 }));
    assert_eq!(display.brightness.unwrap().packed(), 3 << 4 | 15 << 20);
    let out = saved(&display);
    // The interpolation start is never saved.
    assert!(!out.contains_key("start_interpolation"));
    assert_eq!(out.int("teleport_duration"), Some(59));
    assert_eq!(out.get("view_range"), Some(&Tag::Float(2.5)));
    assert_eq!(out.get("shadow_radius"), Some(&Tag::Float(3.0)));
    assert_eq!(out.compound("brightness").unwrap().int("sky"), Some(15));
    assert_eq!(
        keys(&out),
        [&COMMON_SAVED[..], &["brightness", "block_state"]].concat()
    );
}

#[test]
fn wrong_values_take_the_defaults() {
    let stored = Compound::new()
        .with("transformation", text("up"))
        .with("billboard", 2)
        .with("interpolation_duration", text("5"))
        .with("teleport_duration", -3)
        .with("view_range", text("far"))
        .with(
            "brightness",
            Compound::new().with("block", 16).with("sky", 0),
        );
    let display = loaded("minecraft:block_display", &stored);
    assert_eq!(
        display,
        Display::of_type("minecraft:block_display").unwrap()
    );
    for brightness in [
        Compound::new().with("block", 1),
        Compound::new().with("block", -1).with("sky", 1),
    ] {
        let stored = Compound::new().with("brightness", brightness);
        assert_eq!(loaded("minecraft:block_display", &stored).brightness, None);
    }
    let billboard = Compound::new().with("billboard", text(BILLBOARDS[1]));
    assert_eq!(loaded("minecraft:block_display", &billboard).billboard, 1);
}

#[test]
fn a_block_state_loads_and_saves() {
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let display = loaded(
        "minecraft:block_display",
        &Compound::new().with("block_state", text("minecraft:stone")),
    );
    assert_eq!(display.content, Content::Block(stone));
    assert_eq!(
        saved(&display).string("block_state"),
        Some("minecraft:stone")
    );
}

#[test]
fn an_item_display_keeps_its_stack_and_context() {
    let stored = Compound::new()
        .with("item", item("minecraft:diamond_sword"))
        .with("item_display", text("on_shelf"));
    let display = loaded("minecraft:item_display", &stored);
    let Content::Item { stack, context } = &display.content else {
        panic!("not an item display");
    };
    assert_eq!(stack.item().name(), "minecraft:diamond_sword");
    assert_eq!(*context, 9);
    let out = saved(&display);
    assert_eq!(keys(&out)[10..], ["item", "item_display"]);
    assert_eq!(out.string("item_display"), Some("on_shelf"));
    assert_eq!(loaded("minecraft:item_display", &out), display);

    let unknown = Compound::new().with("item", item("minecraft:nope"));
    let display = loaded("minecraft:item_display", &unknown);
    assert!(!saved(&display).contains_key("item"));
}

#[test]
fn text_settings_load_and_the_text_is_kept_without_a_new_one() {
    let stored = Compound::new()
        .with("text", text("hello"))
        .with("line_width", 50)
        .with("background", -1)
        .with("text_opacity", 200)
        .with("shadow", true)
        .with("see_through", 1)
        .with("default_background", false)
        .with("alignment", text("right"));
    let mut display = loaded("minecraft:text_display", &stored);
    let Content::Text(content) = &display.content else {
        panic!("not a text display");
    };
    assert_eq!(content.text, TextComponent::text("hello"));
    assert_eq!(content.opacity, -56);
    assert_eq!(content.flags, 1 | 2 | FLAG_ALIGN_RIGHT);
    let out = saved(&display);
    assert_eq!(out.string("alignment"), Some("right"));
    assert_eq!(out.string("text"), Some("hello"));

    // Left alignment wins over right in the saved form.
    let Content::Text(content) = &mut display.content else {
        unreachable!();
    };
    content.flags |= FLAG_ALIGN_LEFT;
    assert_eq!(saved(&display).string("alignment"), Some("left"));

    for stored in [Compound::new(), Compound::new().with("text", 5)] {
        display.read(&stored);
        let Content::Text(content) = &display.content else {
            unreachable!();
        };
        assert_eq!(content.pending, None);
        assert_eq!(content.text, TextComponent::text("hello"));
        assert_eq!((content.line_width, content.flags), (200, 0));
    }
}

#[test]
fn a_loaded_text_is_saved_as_given_until_resolved_and_kept_when_resolution_fails() {
    let mut display = Display::of_type("minecraft:text_display").unwrap();
    let selector = Tag::Compound(Compound::new().with("selector", "@s"));
    display.read(&Compound::new().with("text", selector.clone()));
    assert_eq!(saved(&display).get("text"), Some(&selector));
    display.resolve_text(|tag| {
        assert_eq!(tag, &selector);
        None
    });
    assert_eq!(saved(&display).string("text"), Some(""));
    display.read(&Compound::new().with("text", selector));
    display.resolve_text(|_| Some(TextComponent::text("Steve")));
    assert_eq!(saved(&display).string("text"), Some("Steve"));
}

#[test]
fn only_settings_off_their_default_are_paired_in_both_versions() {
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        with_version(version, || {
            for name in TYPES {
                let mut base = base_of(name);
                let display = Display::of_type(name).unwrap();
                display.sync_loaded(&mut base);
                assert_eq!(base.data.values(), [], "{name}");
                // The interpolation start is sent after every load, even at its default.
                assert_eq!(packed(&mut base), [(8, DataValue::Int(0))], "{name}");
            }
        });
    }
}

#[test]
fn each_setting_has_its_index() {
    let transformation = Transformation {
        translation: [1.0, 0.0, 0.0],
        left_rotation: Quaternion::new(1.0, 0.0, 0.0, 0.0),
        scale: [2.0, 1.0, 1.0],
        right_rotation: Quaternion::new(0.0, 1.0, 0.0, 0.0),
    };
    let stored = Compound::new()
        .with("transformation", transformation.encode())
        .with("billboard", text("vertical"))
        .with("interpolation_duration", 2)
        .with("start_interpolation", 3)
        .with("teleport_duration", 4)
        .with("view_range", Tag::Float(2.0))
        .with("shadow_radius", Tag::Float(1.0))
        .with("shadow_strength", Tag::Float(0.5))
        .with("width", Tag::Float(1.0))
        .with("height", Tag::Float(1.0))
        .with("glow_color_override", 5)
        .with(
            "brightness",
            Compound::new().with("block", 1).with("sky", 2),
        )
        .with("block_state", text("minecraft:stone"))
        .with("item", item("minecraft:stone"))
        .with("item_display", text("head"))
        .with("text", text("a"))
        .with("line_width", 1)
        .with("background", 1)
        .with("text_opacity", 1)
        .with("shadow", true);
    for (name, last) in TYPES.into_iter().zip([23, 24, 27]) {
        let mut base = base_of(name);
        loaded(name, &stored).sync_loaded(&mut base);
        let expected: Vec<u8> = (8..=last).collect();
        assert_eq!(indices(base.data.values()), expected, "{name}");
    }
    let mut base = base_of("minecraft:block_display");
    loaded("minecraft:block_display", &stored).sync_loaded(&mut base);
    let value = |index| base.data.get(index).cloned();
    assert_eq!(value(8), Some(DataValue::Int(3)));
    assert_eq!(value(9), Some(DataValue::Int(2)));
    assert_eq!(value(10), Some(DataValue::Int(4)));
    assert_eq!(
        value(11),
        Some(DataValue::Encoded(float_bytes(&[1.0, 0.0, 0.0])))
    );
    assert_eq!(
        value(14),
        Some(DataValue::Encoded(float_bytes(&[0.0, 1.0, 0.0, 0.0])))
    );
    assert_eq!(value(15), Some(DataValue::Byte(1)));
    assert_eq!(value(16), Some(DataValue::Int(1 << 4 | 2 << 20)));
    assert_eq!(value(17), Some(DataValue::Float(2.0)));
    assert_eq!(value(22), Some(DataValue::Int(5)));
}

#[test]
fn a_value_back_at_its_default_is_sent_and_an_unchanged_one_is_not() {
    for name in TYPES {
        let transformation = Transformation {
            translation: [1.0, 1.0, 1.0],
            left_rotation: Quaternion::new(1.0, 0.0, 0.0, 0.0),
            ..Transformation::IDENTITY
        };
        let changed = Compound::new()
            .with("transformation", transformation.encode())
            .with("block_state", text("minecraft:stone"))
            .with("text", text("a"));
        let mut base = base_of(name);
        base.custom_name = Some(text("Bob"));
        let mut display = loaded(name, &changed);
        display.sync_loaded(&mut base);
        packed(&mut base);

        display.sync_loaded(&mut base);
        assert_eq!(indices(&packed(&mut base)), [8], "{name}");

        base.custom_name = None;
        display.read(&Compound::new());
        display.sync_loaded(&mut base);
        let values = packed(&mut base);
        // An absent text keeps the old one, so it is not sent.
        let mut expected = vec![2, 8, 11, 13];
        if name == "minecraft:block_display" {
            expected.push(23);
        }
        assert_eq!(indices(&values), expected, "{name}");
        assert_eq!(values[0].1, DataValue::Encoded(vec![0]));
        assert_eq!(
            values[2].1,
            DataValue::Encoded(float_bytes(&[0.0, 0.0, 0.0]))
        );
    }
}

#[test]
fn an_emptied_stack_and_text_are_sent() {
    plank_mojang::testing::install_registries().unwrap();
    let mut base = base_of("minecraft:item_display");
    let stone = ItemId::from_name("minecraft:stone").unwrap();
    let mut display = Display::new(Content::Item {
        stack: ItemStack::of(stone, 1),
        context: 0,
    });
    display.sync_loaded(&mut base);
    packed(&mut base);
    display.sync_loaded(&mut base);
    // A load always makes a new stack.
    assert_eq!(indices(&packed(&mut base)), [8, 23]);
    display.read(&Compound::new());
    display.sync_loaded(&mut base);
    assert_eq!(packed(&mut base)[1], (23, DataValue::Encoded(vec![0])));

    let mut base = base_of("minecraft:text_display");
    let mut display = loaded(
        "minecraft:text_display",
        &Compound::new().with("text", text("a")),
    );
    display.sync_loaded(&mut base);
    packed(&mut base);
    display.read(&Compound::new().with("text", text("")));
    display.resolve_text(|_| Some(TextComponent::text("")));
    display.sync_loaded(&mut base);
    // The empty string as network NBT.
    assert_eq!(
        packed(&mut base)[1],
        (23, DataValue::Encoded(vec![8, 0, 0]))
    );
}

#[test]
fn zeros_of_two_signs_differ_on_the_wire() {
    let mut base = base_of("minecraft:block_display");
    let mut display = Display::of_type("minecraft:block_display").unwrap();
    display.shadow_radius = -0.0;
    display.sync(&mut base);
    assert_eq!(indices(&packed(&mut base)), [18]);
    display.shadow_radius = 0.0;
    display.sync(&mut base);
    assert_eq!(packed(&mut base), [(18, DataValue::Float(0.0))]);
    display.shadow_strength = f32::NAN;
    display.sync(&mut base);
    packed(&mut base);
    display.sync(&mut base);
    assert!(!base.data.is_dirty());
    // The view range defaults to 1, so neither zero is a reset.
    for zero in [0.0_f32, -0.0, 0.0] {
        display.view_range = zero;
        display.sync(&mut base);
        let sent: Vec<_> = packed(&mut base)
            .into_iter()
            .map(|(index, value)| match value {
                DataValue::Float(v) => (index, v.to_bits()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(sent, [(17, zero.to_bits())]);
    }
}
