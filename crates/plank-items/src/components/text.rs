//! Text components inside items (`custom_name`, `item_name`, `lore`, sign texts, ...), with
//! vanilla's component codec written against [`Ops`].
//!
//! Values are [`plank_types::TextComponent`]s. The codec follows vanilla's
//! `ComponentSerialization`: plain literal text with no style and no children is a bare string;
//! otherwise a map with the content fields (`text`, or `translate`/`fallback`/`with`), then
//! `extra`, then the style fields. Decoding also accepts a non-empty list (the first element
//! with the rest appended) and an explicit `type` field.
//!
//! Plank's text model lacks keybind, score, selector, NBT and object contents, `shadow_color`,
//! `font`, `show_item` hover events and `show_dialog`/`custom` click events. A component using
//! any of them is kept as [`Text::Raw`]: it is written back exactly in the format it was read
//! from (on the wire text is network NBT, so a raw NBT component is sent unchanged), but it
//! cannot be hashed (the slot resyncs instead).

use plank_nbt::Tag;
use plank_types::Identifier;
use plank_types::text::{
    ClickEvent, Content, HoverEvent, Style, TextColor, TextComponent, TranslationArg,
    uuid_from_ints, uuid_to_ints,
};

use crate::codec::{Codec, Error, ErrorKind, MapReader, MapWriter, Result};
use crate::ops::{NbtOps, Number, Ops, View};
use crate::raw::Dyn;
use crate::registry::{EntityTypes, Ref};
use crate::wire::{Reader, Wire, Writer};

/// A text component value.
#[derive(Debug, Clone, PartialEq)]
pub enum Text {
    /// A component Plank models.
    Component(TextComponent),
    /// A component using features Plank does not model, kept as read.
    Raw(Dyn),
}

impl Text {
    /// A literal text.
    pub fn literal(text: impl Into<String>) -> Self {
        Self::Component(TextComponent::text(text))
    }

    /// The modelled component, if this is one.
    pub fn component(&self) -> Option<&TextComponent> {
        match self {
            Self::Component(c) => Some(c),
            Self::Raw(_) => None,
        }
    }
}

impl From<TextComponent> for Text {
    fn from(component: TextComponent) -> Self {
        Self::Component(component)
    }
}

impl Codec for Text {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        match self {
            Self::Component(c) => encode_component(ops, c),
            Self::Raw(raw) => raw.write(ops),
        }
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        match decode_component(ops, value, 0) {
            Ok(c) => Ok(Self::Component(c)),
            Err(e) if e.kind() == ErrorKind::Unsupported => Dyn::read(ops, value).map(Self::Raw),
            Err(e) => Err(e),
        }
    }
}

/// `ComponentSerialization.STREAM_CODEC`: the persistent form as network NBT.
impl Wire for Text {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.nbt(&self.encode(&NbtOps)?)
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        r.nested(|r| {
            let tag = r
                .nbt()?
                .ok_or_else(|| Error::invalid("empty text component"))?;
            Self::decode(&NbtOps, &tag)
        })
    }
}

/// Text nesting accepted when decoding (vanilla relies on the NBT depth limit of 512).
const MAX_TEXT_DEPTH: usize = 512;

/// Encodes a component with vanilla's codec.
pub fn encode_component<O: Ops>(ops: &O, component: &TextComponent) -> Result<O::Value> {
    if let (true, Content::Text(text)) = (component.is_plain_text(), &component.content) {
        return Ok(ops.create_string(text));
    }
    let mut w = MapWriter::new(ops);
    match &component.content {
        Content::Text(text) => w.raw("text", ops.create_string(text)),
        Content::Translatable {
            key,
            args,
            fallback,
        } => {
            w.raw("translate", ops.create_string(key));
            if let Some(fallback) = fallback {
                w.raw("fallback", ops.create_string(fallback));
            }
            if !args.is_empty() {
                let args = args
                    .iter()
                    .map(|arg| encode_arg(ops, arg))
                    .collect::<Result<Vec<_>>>()?;
                w.raw("with", ops.create_list(args));
            }
        }
    }
    if !component.extra.is_empty() {
        let extra = component
            .extra
            .iter()
            .map(|child| encode_component(ops, child))
            .collect::<Result<Vec<_>>>()?;
        w.raw("extra", ops.create_list(extra));
    }
    encode_style(ops, &component.style, &mut w)?;
    Ok(w.finish())
}

fn encode_arg<O: Ops>(ops: &O, arg: &TranslationArg) -> Result<O::Value> {
    Ok(match arg {
        TranslationArg::Component(c) => encode_component(ops, c)?,
        TranslationArg::Byte(v) => ops.create_byte(*v),
        TranslationArg::Short(v) => ops.create_short(*v),
        TranslationArg::Int(v) => ops.create_int(*v),
        TranslationArg::Long(v) => ops.create_long(*v),
        TranslationArg::Float(v) => ops.create_float(*v),
        TranslationArg::Double(v) => ops.create_double(*v),
    })
}

fn encode_style<O: Ops>(ops: &O, style: &Style, w: &mut MapWriter<'_, O>) -> Result<()> {
    if let Some(color) = style.color {
        w.raw("color", ops.create_string(&color.serialized()));
    }
    for (name, value) in style.flags() {
        if let Some(value) = value {
            w.raw(name, ops.create_bool(value));
        }
    }
    if let Some(event) = &style.click_event {
        let mut click = MapWriter::new(ops);
        click.raw("action", ops.create_string(event.action()));
        match event {
            ClickEvent::OpenUrl(url) => click.raw("url", ops.create_string(url)),
            ClickEvent::RunCommand(command) | ClickEvent::SuggestCommand(command) => {
                click.raw("command", ops.create_string(command));
            }
            ClickEvent::ChangePage(page) => click.raw("page", ops.create_int(*page)),
            ClickEvent::CopyToClipboard(value) => click.raw("value", ops.create_string(value)),
        }
        w.raw("click_event", click.finish());
    }
    if let Some(event) = &style.hover_event {
        let mut hover = MapWriter::new(ops);
        hover.raw("action", ops.create_string(event.action()));
        match event {
            HoverEvent::ShowText(text) => hover.raw("value", encode_component(ops, text)?),
            HoverEvent::ShowEntity {
                entity_type,
                uuid,
                name,
            } => {
                hover.raw("id", ops.create_string(entity_type.as_str()));
                hover.raw("uuid", ops.create_int_array(uuid_to_ints(*uuid).to_vec()));
                if let Some(name) = name {
                    hover.raw("name", encode_component(ops, name)?);
                }
            }
        }
        w.raw("hover_event", hover.finish());
    }
    if let Some(insertion) = &style.insertion {
        w.raw("insertion", ops.create_string(insertion));
    }
    Ok(())
}

/// Content keys of the content types Plank does not model.
const UNSUPPORTED_CONTENT: [&str; 6] = ["keybind", "score", "selector", "nbt", "sprite", "player"];

/// Decodes a component with vanilla's codec. Features Plank does not model fail with an
/// [`ErrorKind::Unsupported`] error.
pub fn decode_component<O: Ops>(ops: &O, value: &O::Value, depth: usize) -> Result<TextComponent> {
    if depth > MAX_TEXT_DEPTH {
        return Err(Error::invalid("text component nested too deeply"));
    }
    match ops.view(value) {
        View::String(text) => return Ok(TextComponent::text(text)),
        View::List(items) => {
            let mut iter = items.iter();
            let first = iter
                .next()
                .ok_or_else(|| Error::invalid("empty text component list"))?;
            let mut component = decode_component(ops, first, depth + 1)?;
            for item in iter {
                component
                    .extra
                    .push(decode_component(ops, item, depth + 1)?);
            }
            return Ok(component);
        }
        View::Map(_) => {}
        _ => return Err(Error::invalid("expected a text component")),
    }
    let r = MapReader::new(ops, value)?;
    let content = match r.get("type") {
        Some(kind) => {
            let kind = ops
                .get_string(kind)
                .ok_or_else(|| Error::invalid("text component type is not a string"))?;
            match kind {
                "text" => decode_text_content(&r)?,
                "translatable" => decode_translatable(&r, depth)?,
                "keybind" | "score" | "selector" | "nbt" | "object" => {
                    return Err(Error::unsupported(format!("{kind} text components")));
                }
                other => return Err(Error::invalid(format!("unknown text type {other}"))),
            }
        }
        None if r.has("text") => decode_text_content(&r)?,
        None if r.has("translate") => decode_translatable(&r, depth)?,
        None if UNSUPPORTED_CONTENT.iter().any(|key| r.has(key)) => {
            return Err(Error::unsupported("text component contents"));
        }
        None => return Err(Error::invalid("no matching text component content")),
    };
    let extra = match r.get("extra") {
        Some(list) => {
            let items = ops
                .get_list(list)
                .ok_or_else(|| Error::invalid("extra: expected a list"))?;
            if items.is_empty() {
                return Err(Error::invalid("extra: list must not be empty"));
            }
            items
                .iter()
                .map(|item| decode_component(ops, item, depth + 1))
                .collect::<Result<Vec<_>>>()?
        }
        None => Vec::new(),
    };
    let style = decode_style(&r, depth)?;
    Ok(TextComponent {
        content,
        style,
        extra,
    })
}

fn decode_text_content<O: Ops>(r: &MapReader<'_, '_, O>) -> Result<Content> {
    r.req::<String>("text").map(Content::Text)
}

fn decode_translatable<O: Ops>(r: &MapReader<'_, '_, O>, depth: usize) -> Result<Content> {
    let ops = r.ops();
    let key = r.req::<String>("translate")?;
    let fallback = r.lenient::<String>("fallback");
    let args = match r.get("with") {
        Some(list) => ops
            .get_list(list)
            .ok_or_else(|| Error::invalid("with: expected a list"))?
            .iter()
            .map(|arg| decode_arg(ops, arg, depth))
            .collect::<Result<Vec<_>>>()?,
        None => Vec::new(),
    };
    Ok(Content::Translatable {
        key,
        args,
        fallback,
    })
}

fn decode_arg<O: Ops>(ops: &O, value: &O::Value, depth: usize) -> Result<TranslationArg> {
    Ok(match ops.view(value) {
        View::Number(n) => match n {
            Number::Byte(v) => TranslationArg::Byte(v),
            Number::Short(v) => TranslationArg::Short(v),
            Number::Int(v) => TranslationArg::Int(v),
            Number::Long(v) => TranslationArg::Long(v),
            Number::Float(v) => TranslationArg::Float(v),
            Number::Double(v) => TranslationArg::Double(v),
        },
        // Plank's argument model has no boolean; NBT stores one as a byte anyway.
        View::Bool(b) => TranslationArg::Byte(i8::from(b)),
        View::String(s) => TranslationArg::Component(TextComponent::text(s)),
        _ => TranslationArg::Component(decode_component(ops, value, depth + 1)?),
    })
}

fn decode_style<O: Ops>(r: &MapReader<'_, '_, O>, depth: usize) -> Result<Style> {
    let ops = r.ops();
    if r.has("shadow_color") || r.has("font") {
        return Err(Error::unsupported("text shadow colors and fonts"));
    }
    let color = r
        .opt::<String>("color")?
        .map(|text| {
            TextColor::parse(&text).ok_or_else(|| Error::invalid(format!("invalid color {text}")))
        })
        .transpose()?;
    let click_event = r
        .get("click_event")
        .map(|value| decode_click(ops, value))
        .transpose()
        .map_err(|e| e.at("click_event"))?;
    let hover_event = r
        .get("hover_event")
        .map(|value| decode_hover(ops, value, depth))
        .transpose()
        .map_err(|e| e.at("hover_event"))?;
    Ok(Style {
        color,
        bold: r.opt("bold")?,
        italic: r.opt("italic")?,
        underlined: r.opt("underlined")?,
        strikethrough: r.opt("strikethrough")?,
        obfuscated: r.opt("obfuscated")?,
        click_event,
        hover_event,
        insertion: r.opt("insertion")?,
    })
}

fn decode_click<O: Ops>(ops: &O, value: &O::Value) -> Result<ClickEvent> {
    let r = MapReader::new(ops, value)?;
    let action = r.req::<String>("action")?;
    Ok(match action.as_str() {
        "open_url" => ClickEvent::OpenUrl(r.req("url")?),
        "run_command" => ClickEvent::RunCommand(r.req("command")?),
        "suggest_command" => ClickEvent::SuggestCommand(r.req("command")?),
        "change_page" => {
            let page: i32 = r.req("page")?;
            if page <= 0 {
                return Err(Error::invalid(format!("value must be positive: {page}")));
            }
            ClickEvent::ChangePage(page)
        }
        "copy_to_clipboard" => ClickEvent::CopyToClipboard(r.req("value")?),
        "show_dialog" | "custom" => {
            return Err(Error::unsupported(format!("{action} click events")));
        }
        other => return Err(Error::invalid(format!("unknown click action {other}"))),
    })
}

fn decode_hover<O: Ops>(ops: &O, value: &O::Value, depth: usize) -> Result<HoverEvent> {
    let r = MapReader::new(ops, value)?;
    let action = r.req::<String>("action")?;
    Ok(match action.as_str() {
        "show_text" => {
            let text = r
                .get("value")
                .ok_or_else(|| Error::invalid("no key value"))?;
            HoverEvent::ShowText(Box::new(decode_component(ops, text, depth + 1)?))
        }
        "show_entity" => {
            let entity_type = r.req::<Ref<EntityTypes>>("id")?;
            let uuid = r.get("uuid").ok_or_else(|| Error::invalid("no key uuid"))?;
            let uuid = decode_uuid(ops, uuid)?;
            let name = r
                .get("name")
                .map(|name| decode_component(ops, name, depth + 1).map(Box::new))
                .transpose()?;
            HoverEvent::ShowEntity {
                entity_type: Identifier::parse(entity_type.name())
                    .map_err(|e| Error::invalid(e.to_string()))?,
                uuid,
                name,
            }
        }
        "show_item" => return Err(Error::unsupported("show_item hover events")),
        other => return Err(Error::invalid(format!("unknown hover action {other}"))),
    })
}

/// `UUIDUtil.LENIENT_CODEC`: four ints, or a string.
fn decode_uuid<O: Ops>(ops: &O, value: &O::Value) -> Result<uuid::Uuid> {
    if let Some(text) = ops.get_string(value) {
        return uuid::Uuid::parse_str(text).map_err(|e| Error::invalid(e.to_string()));
    }
    let ints = ops
        .get_int_array(value)
        .ok_or_else(|| Error::invalid("expected a UUID"))?;
    let ints: [i32; 4] = ints
        .try_into()
        .map_err(|_| Error::invalid("a UUID needs four ints"))?;
    Ok(uuid_from_ints(ints))
}

/// The NBT form of a text value (for callers that store text in NBT, like sign block
/// entities).
pub fn text_to_nbt(text: &Text) -> Result<Tag> {
    text.encode(&NbtOps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::HashOps;
    use crate::ops::JsonOps;
    use serde_json::json;

    fn round_trip_json(value: &serde_json::Value) {
        let text = Text::decode(&JsonOps, value);
        assert!(text.is_ok(), "{value}: {text:?}");
        let text = text.unwrap_or_else(|_| Text::literal(""));
        assert_eq!(text.encode(&JsonOps).ok(), Some(value.clone()));
        let nbt = text.encode(&NbtOps).unwrap_or(Tag::Byte(0));
        assert_eq!(Text::decode(&NbtOps, &nbt).ok(), Some(text));
    }

    #[test]
    fn components_round_trip() {
        round_trip_json(&json!("plain"));
        round_trip_json(&json!({"translate": "item.minecraft.stone"}));
        round_trip_json(
            &json!({"translate": "a", "fallback": "b", "with": ["x", 3, {"text": "y", "bold": true}]}),
        );
        round_trip_json(&json!({"text": "a", "extra": ["b"], "color": "red", "italic": false}));
        round_trip_json(
            &json!({"text": "", "color": "#123456", "click_event": {"action": "change_page", "page": 2}}),
        );
        round_trip_json(
            &json!({"text": "e", "hover_event": {"action": "show_entity", "id": "minecraft:pig", "uuid": [1, 2, 3, 4]}}),
        );
        round_trip_json(
            &json!({"text": "t", "hover_event": {"action": "show_text", "value": "x"}}),
        );
    }

    #[test]
    fn unsupported_features_are_kept_raw() {
        let value = json!({"keybind": "key.jump", "bold": true});
        let text = Text::decode(&JsonOps, &value).unwrap_or_else(|_| Text::literal(""));
        assert!(matches!(text, Text::Raw(_)));
        assert_eq!(text.encode(&JsonOps).ok(), Some(value));
        assert!(text.encode(&HashOps).is_err());
        let value = json!({"text": "a", "font": "minecraft:alt"});
        assert!(matches!(Text::decode(&JsonOps, &value), Ok(Text::Raw(_))));
    }

    #[test]
    fn lists_and_bad_components() {
        let text = Text::decode(&JsonOps, &json!(["a", "b"])).ok();
        assert_eq!(
            text.and_then(|t| t.encode(&JsonOps).ok()),
            Some(json!({"text": "a", "extra": ["b"]}))
        );
        assert!(Text::decode(&JsonOps, &json!({"color": "red"})).is_err());
        assert!(Text::decode(&JsonOps, &json!({"text": "a", "color": "nope"})).is_err());
        assert!(Text::decode(&JsonOps, &json!([])).is_err());
    }

    #[test]
    fn plain_text_wire_is_an_nbt_string() {
        let mut out = Vec::new();
        assert!(
            Text::literal("hi")
                .write(&mut Writer::new(&mut out))
                .is_ok()
        );
        assert_eq!(out, [8, 0, 2, b'h', b'i']);
        assert_eq!(
            Text::read(&mut Reader::new(&out)).ok(),
            Some(Text::literal("hi"))
        );
    }
}
