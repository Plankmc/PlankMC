//! Wire forms of text components.
//!
//! * In configuration and play, components are network NBT ([`TextComponent`]'s own `Encode`
//!   and `Decode`).
//! * In status and login, components are JSON strings ([`JsonText`]).
//!
//! Like vanilla, plain literal text with no style and no children collapses to a bare string
//! (an NBT string tag or a JSON string).
//!
//! # Byte-exact NBT
//!
//! Paper stores compounds in a fastutil `Object2ObjectOpenHashMap` (initial capacity 8, load
//! factor 0.8; vanilla uses a `java.util.HashMap`) and writes them in that map's iteration
//! order. To produce the same bytes as Paper, [`to_nbt`] inserts the keys of every compound in
//! the order vanilla's codecs emit them and then reorders them like that map would
//! ([`paper_compound_order`]). The golden tests compare whole packets captured from Paper.

use plank_nbt::{Compound, Tag};
use plank_types::Identifier;
use plank_types::text::{
    ClickEvent, Content, HoverEvent, TextColor, TextComponent, TranslationArg, uuid_from_ints,
    uuid_to_ints,
};

use crate::types::{BoundedString, Nbt};
use crate::{Decode, DecodeError, Encode, EncodeError};

/// Maximum JSON length of a login disconnect reason.
const MAX_JSON_TEXT: usize = 262_144;

/// Maximum nesting depth accepted when decoding a component (vanilla limits NBT depth to 512).
const MAX_DEPTH: usize = 512;

// =============================================================================================
// Paper's compound key order
// =============================================================================================

/// Java's `String.hashCode` (over UTF-16 code units).
fn java_string_hash(text: &str) -> i32 {
    text.encode_utf16().fold(0i32, |h, unit| {
        h.wrapping_mul(31).wrapping_add(i32::from(unit))
    })
}

/// fastutil's `HashCommon.mix`.
fn fastutil_mix(hash: i32) -> u32 {
    let h = hash.cast_unsigned().wrapping_mul(0x9E37_79B9);
    h ^ (h >> 16)
}

/// fastutil's `HashCommon.arraySize(expected, 0.8)`: the next power of two of
/// `ceil(expected / 0.8)`, at least 2.
fn fastutil_array_size(expected: usize) -> usize {
    expected
        .saturating_mul(5)
        .div_ceil(4)
        .next_power_of_two()
        .max(2)
}

/// fastutil's `HashCommon.maxFill(n, 0.8)`.
fn fastutil_max_fill(n: usize) -> usize {
    (n * 4).div_ceil(5).min(n - 1)
}

/// The order in which a Paper `CompoundTag` writes keys that were inserted in `keys` order (all
/// distinct): the iteration order of an `Object2ObjectOpenHashMap(8, 0.8f)`, which walks its
/// open-addressing table from the last slot to the first. Returns indices into `keys`.
pub fn paper_compound_order(keys: &[&str]) -> Vec<usize> {
    let mut n = fastutil_array_size(8);
    let mut table: Vec<Option<usize>> = vec![None; n];
    let place = |table: &mut Vec<Option<usize>>, n: usize, index: usize| {
        let mask = n - 1;
        let mut pos = fastutil_mix(java_string_hash(keys[index])) as usize & mask;
        while table[pos].is_some() {
            pos = (pos + 1) & mask;
        }
        table[pos] = Some(index);
    };
    for (size, index) in (0..keys.len()).enumerate() {
        place(&mut table, n, index);
        // `if (size++ >= maxFill) rehash(arraySize(size + 1, f))`, with `size` before the insert.
        if size >= fastutil_max_fill(n) {
            let new_n = fastutil_array_size(size + 2);
            let old = std::mem::replace(&mut table, vec![None; new_n]);
            n = new_n;
            // `rehash` moves the entries from the last slot to the first.
            for index in old.into_iter().rev().flatten() {
                place(&mut table, n, index);
            }
        }
    }
    table.into_iter().rev().flatten().collect()
}

/// Builds a compound from entries in vanilla codec order, reordered like Paper writes them.
fn paper_compound(entries: Vec<(&'static str, Tag)>) -> Compound {
    let keys: Vec<&str> = entries.iter().map(|(k, _)| *k).collect();
    let order = paper_compound_order(&keys);
    let mut slots: Vec<Option<(&'static str, Tag)>> = entries.into_iter().map(Some).collect();
    let mut compound = Compound::new();
    for index in order {
        if let Some((key, value)) = slots[index].take() {
            compound.insert(key, value);
        }
    }
    compound
}

// =============================================================================================
// Encoding
// =============================================================================================

/// Converts a component to its NBT form.
pub fn to_nbt(component: &TextComponent) -> Tag {
    if let (true, Content::Text(text)) = (component.is_plain_text(), &component.content) {
        return Tag::String(text.clone());
    }
    Tag::Compound(to_compound(component))
}

/// An NBT list of components. Like vanilla's `NbtOps`, the list keeps each element's own tag
/// (strings for plain text, compounds otherwise), so it may mix types; the NBT writer turns a
/// mixed list into a compound list and wraps the non-compound elements as `{"": <element>}`
/// (`ListTag.wrapIfNeeded`). Wrapping here as well would wrap them twice.
fn component_list(components: &[TextComponent]) -> Tag {
    Tag::List(components.iter().map(to_nbt).collect())
}

/// A translation argument: a component, or a number as its numeric tag (vanilla's
/// `TranslatableContents.ARG_CODEC` writes primitives as they are).
fn argument_tag(arg: &TranslationArg) -> Tag {
    match arg {
        TranslationArg::Component(component) => to_nbt(component),
        TranslationArg::Byte(v) => Tag::Byte(*v),
        TranslationArg::Short(v) => Tag::Short(*v),
        TranslationArg::Int(v) => Tag::Int(*v),
        TranslationArg::Long(v) => Tag::Long(*v),
        TranslationArg::Float(v) => Tag::Float(*v),
        TranslationArg::Double(v) => Tag::Double(*v),
    }
}

/// The compound form, with keys in Paper's order.
fn to_compound(component: &TextComponent) -> Compound {
    // Vanilla codec order: contents, `extra`, then the style fields.
    let mut entries: Vec<(&'static str, Tag)> = Vec::new();
    match &component.content {
        Content::Text(text) => entries.push(("text", Tag::String(text.clone()))),
        Content::Translatable {
            key,
            args,
            fallback,
        } => {
            entries.push(("translate", Tag::String(key.clone())));
            if let Some(fallback) = fallback {
                entries.push(("fallback", Tag::String(fallback.clone())));
            }
            if !args.is_empty() {
                entries.push(("with", Tag::List(args.iter().map(argument_tag).collect())));
            }
        }
    }
    if !component.extra.is_empty() {
        entries.push(("extra", component_list(&component.extra)));
    }
    let style = &component.style;
    if let Some(color) = style.color {
        entries.push(("color", Tag::String(color.serialized())));
    }
    for (name, value) in style.flags() {
        if let Some(value) = value {
            entries.push((name, Tag::from(value)));
        }
    }
    if let Some(event) = &style.click_event {
        entries.push(("click_event", Tag::Compound(click_event_compound(event))));
    }
    if let Some(event) = &style.hover_event {
        entries.push(("hover_event", Tag::Compound(hover_event_compound(event))));
    }
    if let Some(insertion) = &style.insertion {
        entries.push(("insertion", Tag::String(insertion.clone())));
    }
    paper_compound(entries)
}

/// A click event: the action's fields, then `action` (vanilla's dispatch codec appends the
/// type key last).
fn click_event_compound(event: &ClickEvent) -> Compound {
    let field = match event {
        ClickEvent::OpenUrl(url) => ("url", Tag::String(url.clone())),
        ClickEvent::RunCommand(command) | ClickEvent::SuggestCommand(command) => {
            ("command", Tag::String(command.clone()))
        }
        ClickEvent::ChangePage(page) => ("page", Tag::Int(*page)),
        ClickEvent::CopyToClipboard(value) => ("value", Tag::String(value.clone())),
    };
    paper_compound(vec![field, ("action", Tag::String(event.action().into()))])
}

/// A hover event: the action's fields, then `action`.
fn hover_event_compound(event: &HoverEvent) -> Compound {
    let mut entries = Vec::new();
    match event {
        HoverEvent::ShowText(text) => entries.push(("value", to_nbt(text))),
        HoverEvent::ShowEntity {
            entity_type,
            uuid,
            name,
        } => {
            entries.push(("id", Tag::String(entity_type.to_string())));
            entries.push(("uuid", Tag::IntArray(uuid_to_ints(*uuid).to_vec())));
            if let Some(name) = name {
                entries.push(("name", to_nbt(name)));
            }
        }
    }
    entries.push(("action", Tag::String(event.action().into())));
    paper_compound(entries)
}

impl Encode for TextComponent {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        Nbt(Some(to_nbt(self))).encode(out)
    }
}

// =============================================================================================
// Decoding
// =============================================================================================

fn invalid(what: &'static str) -> DecodeError {
    DecodeError::InvalidValue { what, value: 0 }
}

/// Converts the NBT form of a component back to a [`TextComponent`].
///
/// Accepts what vanilla's component codec accepts for the modelled parts: a bare string, a
/// list (the first element with the others as children), a compound with `text` or `translate`
/// content (with or without `type`), and wrapped heterogeneous list elements. Unmodelled style
/// keys (`shadow_color`, `font`) are ignored; unmodelled contents (keybind, score, selector,
/// nbt, object), click actions and hover actions are errors.
pub fn from_nbt(tag: &Tag) -> Result<TextComponent, DecodeError> {
    from_nbt_at(tag, 0)
}

fn from_nbt_at(tag: &Tag, depth: usize) -> Result<TextComponent, DecodeError> {
    if depth > MAX_DEPTH {
        return Err(invalid("text component depth"));
    }
    match tag {
        Tag::String(text) => Ok(TextComponent::text(text.clone())),
        Tag::List(items) => {
            let mut items = items.iter();
            let mut first = from_nbt_at(
                items.next().ok_or(invalid("empty component list"))?,
                depth + 1,
            )?;
            for item in items {
                first.extra.push(from_nbt_at(item, depth + 1)?);
            }
            Ok(first)
        }
        Tag::Compound(compound) => {
            if compound.len() == 1
                && let Some(inner) = compound.get("")
            {
                return from_nbt_at(inner, depth + 1);
            }
            from_compound(compound, depth)
        }
        _ => Err(invalid("text component tag")),
    }
}

fn from_compound(compound: &Compound, depth: usize) -> Result<TextComponent, DecodeError> {
    let content = if let Some(text) = compound.get("text") {
        Content::Text(text.as_str().ok_or(invalid("text"))?.to_owned())
    } else if let Some(key) = compound.get("translate") {
        let key = key.as_str().ok_or(invalid("translate"))?.to_owned();
        let fallback = match compound.get("fallback") {
            Some(tag) => Some(tag.as_str().ok_or(invalid("fallback"))?.to_owned()),
            None => None,
        };
        let args = match compound.get("with") {
            Some(Tag::List(items)) => items
                .iter()
                .map(|item| argument(item, depth + 1))
                .collect::<Result<_, _>>()?,
            Some(_) => return Err(invalid("with")),
            None => Vec::new(),
        };
        Content::Translatable {
            key,
            args,
            fallback,
        }
    } else {
        return Err(invalid("text component content"));
    };
    let mut component = TextComponent {
        content,
        ..TextComponent::default()
    };
    match compound.get("extra") {
        Some(Tag::List(items)) => {
            for item in items {
                component.extra.push(from_nbt_at(item, depth + 1)?);
            }
        }
        Some(_) => return Err(invalid("extra")),
        None => {}
    }
    let style = &mut component.style;
    if let Some(color) = compound.get("color") {
        style.color = Some(
            TextColor::parse(color.as_str().ok_or(invalid("color"))?).ok_or(invalid("color"))?,
        );
    }
    let flag = |name: &str| -> Result<Option<bool>, DecodeError> {
        compound
            .get(name)
            .map(|tag| tag.to_bool().ok_or(invalid("style flag")))
            .transpose()
    };
    style.bold = flag("bold")?;
    style.italic = flag("italic")?;
    style.underlined = flag("underlined")?;
    style.strikethrough = flag("strikethrough")?;
    style.obfuscated = flag("obfuscated")?;
    if let Some(event) = compound.get("click_event") {
        style.click_event = Some(click_event(event)?);
    }
    if let Some(event) = compound.get("hover_event") {
        style.hover_event = Some(hover_event(event, depth)?);
    }
    if let Some(insertion) = compound.get("insertion") {
        style.insertion = Some(insertion.as_str().ok_or(invalid("insertion"))?.to_owned());
    }
    Ok(component)
}

/// A translation argument: a component, or a number that vanilla keeps as a primitive.
fn argument(tag: &Tag, depth: usize) -> Result<TranslationArg, DecodeError> {
    Ok(match tag {
        Tag::Byte(v) => TranslationArg::Byte(*v),
        Tag::Short(v) => TranslationArg::Short(*v),
        Tag::Int(v) => TranslationArg::Int(*v),
        Tag::Long(v) => TranslationArg::Long(*v),
        Tag::Float(v) => TranslationArg::Float(*v),
        Tag::Double(v) => TranslationArg::Double(*v),
        _ => TranslationArg::Component(from_nbt_at(tag, depth)?),
    })
}

fn string_field(compound: &Compound, key: &'static str) -> Result<String, DecodeError> {
    compound.string(key).map(str::to_owned).ok_or(invalid(key))
}

fn click_event(tag: &Tag) -> Result<ClickEvent, DecodeError> {
    let Tag::Compound(compound) = tag else {
        return Err(invalid("click_event"));
    };
    Ok(match compound.string("action") {
        Some("open_url") => ClickEvent::OpenUrl(string_field(compound, "url")?),
        Some("run_command") => ClickEvent::RunCommand(string_field(compound, "command")?),
        Some("suggest_command") => ClickEvent::SuggestCommand(string_field(compound, "command")?),
        Some("change_page") => ClickEvent::ChangePage(
            compound
                .get("page")
                .and_then(Tag::to_int)
                .ok_or(invalid("page"))?,
        ),
        Some("copy_to_clipboard") => ClickEvent::CopyToClipboard(string_field(compound, "value")?),
        _ => return Err(invalid("click_event action")),
    })
}

fn hover_event(tag: &Tag, depth: usize) -> Result<HoverEvent, DecodeError> {
    let Tag::Compound(compound) = tag else {
        return Err(invalid("hover_event"));
    };
    Ok(match compound.string("action") {
        Some("show_text") => HoverEvent::ShowText(Box::new(from_nbt_at(
            compound.get("value").ok_or(invalid("value"))?,
            depth + 1,
        )?)),
        Some("show_entity") => {
            let entity_type = Identifier::parse(&string_field(compound, "id")?)?;
            let uuid = match compound.get("uuid") {
                Some(Tag::IntArray(ints)) => {
                    let ints: [i32; 4] = ints.as_slice().try_into().map_err(|_| invalid("uuid"))?;
                    uuid_from_ints(ints)
                }
                Some(Tag::String(text)) => text.parse().map_err(|_| invalid("uuid"))?,
                _ => return Err(invalid("uuid")),
            };
            let name = match compound.get("name") {
                Some(name) => Some(Box::new(from_nbt_at(name, depth + 1)?)),
                None => None,
            };
            HoverEvent::ShowEntity {
                entity_type,
                uuid,
                name,
            }
        }
        _ => return Err(invalid("hover_event action")),
    })
}

impl Decode for TextComponent {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match Nbt::decode(input)?.0 {
            Some(tag) => from_nbt(&tag),
            None => Err(invalid("empty text component")),
        }
    }
}

// =============================================================================================
// JSON
// =============================================================================================

/// A text component sent as a JSON string (status MOTD, login disconnect).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonText(pub TextComponent);

impl Encode for JsonText {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        BoundedString::<MAX_JSON_TEXT>(self.0.to_json().to_string()).encode(out)
    }
}

impl Decode for JsonText {
    /// Decodes only the literal text of the component; enough for test clients and logs.
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let raw = BoundedString::<MAX_JSON_TEXT>::decode(input)?.0;
        let value: serde_json::Value =
            serde_json::from_str(&raw).map_err(|e| DecodeError::InvalidJson(e.to_string()))?;
        Ok(Self(TextComponent::text(plain_text_of_json(&value))))
    }
}

fn plain_text_of_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Object(map) => {
            let mut text = map
                .get("text")
                .or_else(|| map.get("translate"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if let Some(serde_json::Value::Array(extra)) = map.get("extra") {
                for child in extra {
                    text.push_str(&plain_text_of_json(child));
                }
            }
            text
        }
        serde_json::Value::Array(items) => items.iter().map(plain_text_of_json).collect(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_exact;
    use plank_types::text::{NamedColor, Style};
    use proptest::prelude::*;
    use uuid::Uuid;

    fn enc<T: Encode>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.encode(&mut out).unwrap();
        out
    }

    #[test]
    fn plain_text_is_an_nbt_string() {
        assert_eq!(enc(&TextComponent::text("hi")), [8, 0, 2, b'h', b'i']);
    }

    #[test]
    fn styled_text_is_a_compound() {
        let tag = to_nbt(&TextComponent::text("x").color(TextColor::Named(NamedColor::Red)));
        let compound = tag.as_compound().unwrap();
        assert_eq!(compound.get("text").and_then(Tag::as_str), Some("x"));
        assert_eq!(compound.get("color").and_then(Tag::as_str), Some("red"));
    }

    #[test]
    fn java_hashes_match_known_values() {
        // `"hello".hashCode()` and `"".hashCode()` in Java.
        assert_eq!(java_string_hash("hello"), 99_162_322);
        assert_eq!(java_string_hash(""), 0);
        // Overflows like a Java int.
        assert_eq!(java_string_hash("strikethrough"), -972_521_773);
    }

    #[test]
    fn fastutil_sizes() {
        assert_eq!(fastutil_array_size(8), 16);
        assert_eq!(fastutil_max_fill(16), 13);
        assert_eq!(fastutil_array_size(15), 32);
    }

    #[test]
    fn paper_order_matches_the_capture() {
        // Key orders observed in Paper's join message (`paper-capture.txt` line 264).
        let order = |keys: &[&str]| -> Vec<String> {
            paper_compound_order(keys)
                .into_iter()
                .map(|i| keys[i].to_owned())
                .collect()
        };
        assert_eq!(
            order(&["translate", "with", "color"]),
            ["color", "with", "translate"]
        );
        assert_eq!(
            order(&["text", "click_event", "hover_event", "insertion"]),
            ["click_event", "insertion", "hover_event", "text"]
        );
        assert_eq!(order(&["command", "action"]), ["command", "action"]);
        assert_eq!(
            order(&["id", "uuid", "name", "action"]),
            ["name", "id", "action", "uuid"]
        );
    }

    #[test]
    fn paper_order_survives_a_rehash() {
        let keys: Vec<String> = (0..40).map(|i| format!("key{i}")).collect();
        let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        let mut order = paper_compound_order(&refs);
        assert_eq!(order.len(), 40);
        order.sort_unstable();
        assert_eq!(order, (0..40).collect::<Vec<_>>());
    }

    #[test]
    fn mixed_lists_wrap_strings() {
        let c = TextComponent::translatable(
            "k",
            vec![
                TextComponent::text("a"),
                TextComponent::text("b").color(TextColor::Rgb(0x12_3456)),
            ],
        );
        let tag = to_nbt(&c);
        let with = tag.as_compound().unwrap().list("with").unwrap();
        // The tag keeps the mixed list; the writer wraps the string once.
        assert_eq!(with[0], Tag::from("a"));
        let bytes = enc(&c);
        // A compound list of two; the first is `{"": "a"}`.
        let wrapped = [10, 0, 0, 0, 2, 8, 0, 0, 0, 1, b'a', 0];
        assert!(
            bytes.windows(wrapped.len()).any(|w| w == wrapped),
            "{bytes:?}"
        );
        assert_eq!(decode_exact::<TextComponent>(&bytes).unwrap(), c);
        // All strings: a list of strings.
        let plain = TextComponent::translatable("k", vec!["a".into(), "b".into()]);
        let tag = to_nbt(&plain);
        assert_eq!(
            tag.as_compound().unwrap().list("with").unwrap()[1],
            Tag::from("b")
        );
    }

    #[test]
    fn primitive_arguments_stay_numbers() {
        let tag = Tag::Compound(
            Compound::new()
                .with("translate", "k")
                .with("with", Tag::List(vec![Tag::Int(5), Tag::Float(0.5)])),
        );
        let c = from_nbt(&tag).unwrap();
        assert_eq!(
            c,
            TextComponent::translatable_with("k", vec![5.into(), 0.5f32.into()])
        );
        assert_eq!(to_nbt(&c), tag);
        // Mixed with a string: one compound list, numbers and string wrapped once.
        let c = TextComponent::translatable_with("k", vec![1.into(), "x".into()]);
        let bytes = enc(&c);
        assert_eq!(decode_exact::<TextComponent>(&bytes).unwrap(), c);
        assert_eq!(enc(&decode_exact::<TextComponent>(&bytes).unwrap()), bytes);
    }

    #[test]
    fn rejects_unmodelled_content() {
        let tag = Tag::Compound(Compound::new().with("keybind", "key.jump"));
        assert!(from_nbt(&tag).is_err());
        let click = Compound::new()
            .with("action", "show_dialog")
            .with("dialog", "x");
        let tag = Tag::Compound(Compound::new().with("text", "a").with("click_event", click));
        assert!(from_nbt(&tag).is_err());
    }

    fn arb_color() -> impl Strategy<Value = Option<TextColor>> {
        prop_oneof![
            Just(None),
            (0..16usize).prop_map(|i| Some(TextColor::Named(NamedColor::ALL[i]))),
            (0..=0x00FF_FFFFu32).prop_map(|rgb| Some(TextColor::Rgb(rgb))),
        ]
    }

    fn arb_click() -> impl Strategy<Value = Option<ClickEvent>> {
        prop_oneof![
            Just(None),
            "[a-z/ ]{0,8}".prop_map(|s| Some(ClickEvent::SuggestCommand(s))),
            "[a-z/ ]{0,8}".prop_map(|s| Some(ClickEvent::RunCommand(s))),
            "[a-z:/.]{0,8}".prop_map(|s| Some(ClickEvent::OpenUrl(s))),
            "[a-z]{0,8}".prop_map(|s| Some(ClickEvent::CopyToClipboard(s))),
            (1..100i32).prop_map(|p| Some(ClickEvent::ChangePage(p))),
        ]
    }

    fn arb_leaf() -> impl Strategy<Value = TextComponent> {
        (
            "\\PC{0,8}",
            arb_color(),
            proptest::option::of(any::<bool>()),
            proptest::option::of(any::<bool>()),
            arb_click(),
            proptest::option::of("[a-z]{0,6}"),
            proptest::option::of(any::<u128>()),
        )
            .prop_map(
                |(text, color, bold, italic, click_event, insertion, entity)| TextComponent {
                    content: Content::Text(text.clone()),
                    style: Style {
                        color,
                        bold,
                        italic,
                        click_event,
                        insertion,
                        hover_event: entity.map(|id| HoverEvent::ShowEntity {
                            entity_type: Identifier::minecraft("player").unwrap(),
                            uuid: Uuid::from_u128(id),
                            name: Some(Box::new(TextComponent::text(text))),
                        }),
                        ..Style::default()
                    },
                    extra: Vec::new(),
                },
            )
    }

    fn arb_arg(
        inner: impl Strategy<Value = TextComponent> + Clone + 'static,
    ) -> impl Strategy<Value = TranslationArg> {
        prop_oneof![
            inner.prop_map(TranslationArg::Component),
            any::<i32>().prop_map(TranslationArg::Int),
            any::<i64>().prop_map(TranslationArg::Long),
            any::<f32>().prop_map(TranslationArg::Float),
            any::<i8>().prop_map(TranslationArg::Byte),
        ]
    }

    fn arb_component() -> impl Strategy<Value = TextComponent> {
        arb_leaf().prop_recursive(3, 16, 3, |inner| {
            prop_oneof![
                (arb_leaf(), proptest::collection::vec(inner.clone(), 1..3)).prop_map(
                    |(mut leaf, extra)| {
                        leaf.extra = extra;
                        leaf
                    }
                ),
                (
                    "[a-z.]{1,12}",
                    proptest::collection::vec(arb_arg(inner), 0..3),
                    proptest::option::of("[a-z]{0,4}")
                )
                    .prop_map(|(key, args, fallback)| TextComponent {
                        content: Content::Translatable {
                            key,
                            args,
                            fallback,
                        },
                        ..TextComponent::default()
                    }),
            ]
        })
    }

    proptest! {
        #[test]
        fn component_nbt_round_trip(component in arb_component()) {
            let bytes = enc(&component);
            let decoded = decode_exact::<TextComponent>(&bytes).unwrap();
            prop_assert_eq!(&decoded, &component);
            prop_assert_eq!(enc(&decoded), bytes);
        }
    }
}
