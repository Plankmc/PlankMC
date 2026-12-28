//! Text components inside items (`custom_name`, `item_name`, `lore`, books, sign texts, ...),
//! with vanilla's component codec written against [`Ops`].
//!
//! Values are [`plank_types::TextComponent`]s. The codec follows vanilla's
//! `ComponentSerialization`: plain literal text with no style and no children is a bare string;
//! otherwise a map with the content fields, then `extra`, then the style fields (`color`,
//! `shadow_color`, the flags, `click_event`, `hover_event`, `insertion`, `font`). Decoding also
//! accepts a non-empty list (the first element with the rest appended), an explicit `type`
//! field, and finds the content by its fields in vanilla's order otherwise.
//!
//! Every content type, style field and event is modelled, so text values hash like the
//! client's. The parts the text model keeps as NBT trees go through their schema here:
//!
//! * `show_item` components are decoded as a [`ComponentPatch`] and stored in their NBT form,
//!   so they re-encode (and hash) with the component codecs;
//! * the `custom` click payload is plain NBT (vanilla `ExtraCodecs.NBT`), converted like
//!   `custom_data`;
//! * inline `show_dialog` dialogs are kept as their NBT tree (Plank has no dialog schema; a
//!   reference to a registered dialog is the usual form).
//!
//! Selector, NBT path and coordinate strings are kept as text and not parsed, so that no stored
//! item is lost; in a stack a client sends they are checked as vanilla does ([`crate::strict`]).
//!
//! [`Text::Raw`] remains for a component that is valid for vanilla but uses something Plank
//! cannot decode (a `show_item` whose components Plank does not model): it is written back
//! exactly in the format it was read from, but cannot be hashed (the slot resyncs instead).

use plank_nbt::{Compound, Tag};
use plank_types::Identifier;
use plank_types::text::{
    ClickEvent, Content, DataSource, DialogRef, HoverEvent, NbtContent, NbtValue, ObjectContent,
    ObjectInfo, Style, TextColor, TextComponent, TranslationArg, uuid_from_ints, uuid_to_ints,
};

use crate::codec::{Codec, Error, ErrorKind, MapReader, MapWriter, Result, check_int};
use crate::components::profile::{decode_profile, encode_profile_fields};
use crate::ops::{NbtOps, Number, Ops, View};
use crate::patch::ComponentPatch;
use crate::raw::{Dyn, nbt_to, to_nbt};
use crate::registry::{EntityTypes, Ref};
use crate::stack::ItemId;
use crate::strict::{self, ClientChecks};
use crate::wire::{Reader, Wire, Writer};

/// A text component value.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::large_enum_variant,
    reason = "almost every value is a component; boxing would allocate for each one"
)]
pub enum Text {
    /// A component Plank models.
    Component(TextComponent),
    /// A component using data Plank cannot decode, kept as read.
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
            Err(e) if e.kind() == ErrorKind::Unsupported && strict::checks().is_none() => {
                Dyn::read(ops, value).map(Self::Raw)
            }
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

// =============================================================================================
// NBT trees
// =============================================================================================

/// An [`NbtValue`] as a tag.
pub fn nbt_value_to_tag(value: &NbtValue) -> Tag {
    match value {
        NbtValue::Byte(v) => Tag::Byte(*v),
        NbtValue::Short(v) => Tag::Short(*v),
        NbtValue::Int(v) => Tag::Int(*v),
        NbtValue::Long(v) => Tag::Long(*v),
        NbtValue::Float(v) => Tag::Float(*v),
        NbtValue::Double(v) => Tag::Double(*v),
        NbtValue::String(s) => Tag::String(s.clone()),
        NbtValue::List(items) => Tag::List(items.iter().map(nbt_value_to_tag).collect()),
        NbtValue::Compound(entries) => Tag::Compound(
            entries
                .iter()
                .map(|(k, v)| (k.clone(), nbt_value_to_tag(v)))
                .collect::<Compound>(),
        ),
        NbtValue::ByteArray(a) => Tag::ByteArray(a.clone()),
        NbtValue::IntArray(a) => Tag::IntArray(a.clone()),
        NbtValue::LongArray(a) => Tag::LongArray(a.clone()),
    }
}

/// A tag as an [`NbtValue`].
pub fn tag_to_nbt_value(tag: &Tag) -> NbtValue {
    match tag {
        Tag::Byte(v) => NbtValue::Byte(*v),
        Tag::Short(v) => NbtValue::Short(*v),
        Tag::Int(v) => NbtValue::Int(*v),
        Tag::Long(v) => NbtValue::Long(*v),
        Tag::Float(v) => NbtValue::Float(*v),
        Tag::Double(v) => NbtValue::Double(*v),
        Tag::String(s) => NbtValue::String(s.clone()),
        Tag::List(items) => NbtValue::List(items.iter().map(tag_to_nbt_value).collect()),
        Tag::Compound(c) => NbtValue::Compound(
            c.iter()
                .map(|(k, v)| (k.to_owned(), tag_to_nbt_value(v)))
                .collect(),
        ),
        Tag::ByteArray(a) => NbtValue::ByteArray(a.clone()),
        Tag::IntArray(a) => NbtValue::IntArray(a.clone()),
        Tag::LongArray(a) => NbtValue::LongArray(a.clone()),
    }
}

/// `ExtraCodecs.NBT`: any value converted to NBT.
fn decode_nbt<O: Ops>(ops: &O, value: &O::Value) -> Result<NbtValue> {
    to_nbt(ops, value)?
        .map(|tag| tag_to_nbt_value(&tag))
        .ok_or_else(|| Error::invalid("expected an NBT value"))
}

// =============================================================================================
// Encoding
// =============================================================================================

/// Encodes a component with vanilla's codec.
pub fn encode_component<O: Ops>(ops: &O, component: &TextComponent) -> Result<O::Value> {
    if let (true, Content::Text(text)) = (component.is_plain_text(), &component.content) {
        return Ok(ops.create_string(text));
    }
    let mut w = MapWriter::new(ops);
    encode_content(ops, &component.content, &mut w)?;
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

fn encode_content<O: Ops>(ops: &O, content: &Content, w: &mut MapWriter<'_, O>) -> Result<()> {
    match content {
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
        Content::Keybind(key) => w.raw("keybind", ops.create_string(key)),
        Content::Score { name, objective } => {
            let mut score = MapWriter::new(ops);
            score.raw("name", ops.create_string(name));
            score.raw("objective", ops.create_string(objective));
            w.raw("score", score.finish());
        }
        Content::Selector { pattern, separator } => {
            w.raw("selector", ops.create_string(pattern));
            if let Some(separator) = separator {
                w.raw("separator", encode_component(ops, separator)?);
            }
        }
        Content::Nbt(nbt) => {
            w.raw("nbt", ops.create_string(&nbt.path));
            w.def("interpret", &nbt.interpret, &false)?;
            w.def("plain", &nbt.plain, &false)?;
            if let Some(separator) = &nbt.separator {
                w.raw("separator", encode_component(ops, separator)?);
            }
            let value = match &nbt.source {
                DataSource::Entity(s) | DataSource::Block(s) => ops.create_string(s),
                DataSource::Storage(id) => id.encode(ops)?,
            };
            w.raw(nbt.source.kind(), value);
        }
        Content::Object(object) => {
            match &object.info {
                ObjectInfo::Atlas { atlas, sprite } => {
                    w.def("atlas", atlas, &ObjectInfo::default_atlas())?;
                    w.req("sprite", sprite)?;
                }
                ObjectInfo::Player { player, hat } => {
                    let mut profile = MapWriter::new(ops);
                    encode_profile_fields(player, &mut profile).map_err(|e| e.at("player"))?;
                    w.raw("player", profile.finish());
                    w.def("hat", hat, &true)?;
                }
            }
            if let Some(fallback) = &object.fallback {
                w.raw("fallback", encode_component(ops, fallback)?);
            }
        }
    }
    Ok(())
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
    if let Some(shadow) = style.shadow_color {
        w.raw("shadow_color", ops.create_int(shadow));
    }
    for (name, value) in style.flags() {
        if let Some(value) = value {
            w.raw(name, ops.create_bool(value));
        }
    }
    if let Some(event) = &style.click_event {
        w.raw(
            "click_event",
            encode_click(ops, event).map_err(|e| e.at("click_event"))?,
        );
    }
    if let Some(event) = &style.hover_event {
        w.raw(
            "hover_event",
            encode_hover(ops, event).map_err(|e| e.at("hover_event"))?,
        );
    }
    if let Some(insertion) = &style.insertion {
        w.raw("insertion", ops.create_string(insertion));
    }
    if let Some(font) = &style.font {
        w.raw("font", font.encode(ops)?);
    }
    Ok(())
}

fn encode_click<O: Ops>(ops: &O, event: &ClickEvent) -> Result<O::Value> {
    let mut click = MapWriter::new(ops);
    click.raw("action", ops.create_string(event.action()));
    match event {
        ClickEvent::OpenUrl(url) => click.raw("url", ops.create_string(url)),
        ClickEvent::RunCommand(command) | ClickEvent::SuggestCommand(command) => {
            click.raw("command", ops.create_string(command));
        }
        ClickEvent::ChangePage(page) => {
            check_int(*page, 1, i32::MAX).map_err(|e| e.at("page"))?;
            click.raw("page", ops.create_int(*page));
        }
        ClickEvent::CopyToClipboard(value) => click.raw("value", ops.create_string(value)),
        ClickEvent::ShowDialog(dialog) => {
            let dialog = match dialog {
                DialogRef::Reference(id) => id.encode(ops)?,
                DialogRef::Inline(value) => nbt_to(ops, &nbt_value_to_tag(value)),
            };
            click.raw("dialog", dialog);
        }
        ClickEvent::Custom { id, payload } => {
            click.req("id", id)?;
            if let Some(payload) = payload {
                click.raw("payload", nbt_to(ops, &nbt_value_to_tag(payload)));
            }
        }
    }
    Ok(click.finish())
}

fn encode_hover<O: Ops>(ops: &O, event: &HoverEvent) -> Result<O::Value> {
    let mut hover = MapWriter::new(ops);
    hover.raw("action", ops.create_string(event.action()));
    match event {
        HoverEvent::ShowText(text) => hover.raw("value", encode_component(ops, text)?),
        HoverEvent::ShowItem {
            id,
            count,
            components,
        } => {
            let item = item_in_version(id.as_str())
                .ok_or_else(|| Error::invalid(format!("unknown item {id}")))?;
            hover.req("id", &item)?;
            check_int(*count, 1, 99).map_err(|e| e.at("count"))?;
            hover.def("count", count, &1)?;
            let components = components.as_ref().map(|patch| nbt_value_to_tag(patch));
            if let Some(components) = &components
                && let Some(components) = ops.own_nbt(components)
            {
                // The patch is kept in this very form. Reading it only to write it again would
                // double the work with each item shown inside an item's text.
                hover.raw("components", components);
            } else if let Some(components) = &components {
                let patch =
                    ComponentPatch::decode(&NbtOps, components).map_err(|e| e.at("components"))?;
                if !patch.is_empty() {
                    hover.raw("components", patch.encode(ops)?);
                }
            }
        }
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
    Ok(hover.finish())
}

// =============================================================================================
// Decoding
// =============================================================================================

/// The content types in vanilla's fuzzy decoding order (also the `type` names).
const CONTENT_KINDS: [&str; 7] = [
    "text",
    "translatable",
    "keybind",
    "score",
    "selector",
    "nbt",
    "object",
];

/// Decodes a component with vanilla's codec. Data Plank cannot decode (unsupported item
/// components in a `show_item` hover) fails with an [`ErrorKind::Unsupported`] error.
pub fn decode_component<O: Ops>(ops: &O, value: &O::Value, depth: usize) -> Result<TextComponent> {
    strict::nested(|| decode_nested(ops, value, depth))
}

fn decode_nested<O: Ops>(ops: &O, value: &O::Value, depth: usize) -> Result<TextComponent> {
    if depth > MAX_TEXT_DEPTH {
        return Err(Error::invalid("text component nested too deeply"));
    }
    strict::spend(strict::TEXT_COST)?;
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
            if !CONTENT_KINDS.contains(&kind) {
                return Err(Error::invalid(format!("unknown text type {kind}")));
            }
            decode_content(&r, kind, depth)?
        }
        None => fuzzy(&CONTENT_KINDS, |kind| decode_content(&r, kind, depth))
            .map_err(|_| Error::invalid("no matching text component content"))?,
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

/// Vanilla's fuzzy map codec: the first kind that decodes wins. An unsupported error from a
/// kind whose fields are present is kept, so the caller can keep the value raw.
fn fuzzy<T>(kinds: &[&str], mut decode: impl FnMut(&str) -> Result<T>) -> Result<T> {
    let mut unsupported = None;
    for kind in kinds {
        match decode(kind) {
            Ok(value) => return Ok(value),
            Err(e) if e.kind() == ErrorKind::Unsupported => {
                unsupported.get_or_insert(e);
            }
            Err(_) => {}
        }
    }
    Err(unsupported.unwrap_or_else(|| Error::invalid("No matching codec found")))
}

fn optional_text<O: Ops>(
    r: &MapReader<'_, '_, O>,
    key: &str,
    depth: usize,
) -> Result<Option<Box<TextComponent>>> {
    r.get(key)
        .map(|value| {
            decode_component(r.ops(), value, depth + 1)
                .map(Box::new)
                .map_err(|e| e.at(key))
        })
        .transpose()
}

fn decode_content<O: Ops>(r: &MapReader<'_, '_, O>, kind: &str, depth: usize) -> Result<Content> {
    let ops = r.ops();
    Ok(match kind {
        "text" => Content::Text(r.req("text")?),
        "translatable" => decode_translatable(r, depth)?,
        "keybind" => Content::Keybind(r.req("keybind")?),
        "score" => {
            let score = r
                .get("score")
                .ok_or_else(|| Error::invalid("no key score"))?;
            let score = MapReader::new(ops, score).map_err(|e| e.at("score"))?;
            Content::Score {
                name: score.req("name").map_err(|e| e.at("score"))?,
                objective: score.req("objective").map_err(|e| e.at("score"))?,
            }
        }
        "selector" => Content::Selector {
            pattern: readable(r.req("selector")?, |checks, text| checks.selector(text))?,
            separator: optional_text(r, "separator", depth)?,
        },
        "nbt" => {
            let path = readable(r.req("nbt")?, |checks, text| checks.nbt_path(text))?;
            let interpret = r.lenient("interpret").unwrap_or(false);
            let plain = r.lenient("plain").unwrap_or(false);
            if interpret && plain && strict::checks().is_some() {
                return Err(Error::invalid(
                    "'interpret' and 'plain' flags can't be both on",
                ));
            }
            let separator = r
                .get("separator")
                .and_then(|value| decode_component(ops, value, depth + 1).ok())
                .map(Box::new);
            Content::Nbt(Box::new(NbtContent {
                path,
                interpret,
                plain,
                separator,
                source: decode_source(r)?,
            }))
        }
        "object" => Content::Object(Box::new(ObjectContent {
            info: decode_object(r)?,
            fallback: optional_text(r, "fallback", depth)?,
        })),
        other => return Err(Error::invalid(format!("unknown text type {other}"))),
    })
}

/// `DataSources.CODEC`: by the `source` key, or the first source that decodes.
fn decode_source<O: Ops>(r: &MapReader<'_, '_, O>) -> Result<DataSource> {
    let read = |kind: &str| -> Result<DataSource> {
        Ok(match kind {
            "entity" => DataSource::Entity(readable(r.req("entity")?, |checks, text| {
                checks.selector(text)
            })?),
            "block" => DataSource::Block(readable(r.req("block")?, |checks, text| {
                checks.block_pos(text)
            })?),
            "storage" => DataSource::Storage(r.req("storage")?),
            other => return Err(Error::invalid(format!("unknown nbt source {other}"))),
        })
    };
    match r.opt::<String>("source")? {
        Some(kind) => read(&kind),
        None => fuzzy(&["entity", "block", "storage"], read),
    }
}

/// `ObjectInfos.CODEC`: by the `object` key, or the first kind that decodes.
fn decode_object<O: Ops>(r: &MapReader<'_, '_, O>) -> Result<ObjectInfo> {
    let read = |kind: &str| -> Result<ObjectInfo> {
        Ok(match kind {
            "atlas" => ObjectInfo::Atlas {
                atlas: r.def("atlas", ObjectInfo::default_atlas())?,
                sprite: r.req("sprite")?,
            },
            "player" => ObjectInfo::Player {
                player: decode_profile(
                    r.ops(),
                    r.get("player")
                        .ok_or_else(|| Error::invalid("no key player"))?,
                )
                .map_err(|e| e.at("player"))?,
                hat: r.def("hat", true)?,
            },
            other => return Err(Error::invalid(format!("unknown object type {other}"))),
        })
    };
    match r.opt::<String>("object")? {
        Some(kind) => read(&kind),
        None => fuzzy(&["atlas", "player"], read),
    }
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

/// `ExtraCodecs.ARGB_COLOR_CODEC`: an int, or four floats `[r, g, b, a]` in 0..=1.
fn decode_argb<O: Ops>(ops: &O, value: &O::Value) -> Result<i32> {
    if let Some(n) = ops.get_number(value) {
        return Ok(n.as_i32());
    }
    let channels = Vec::<f32>::decode(ops, value)?;
    let [r, g, b, a] = channels[..] else {
        return Err(Error::invalid("expected an int or four floats"));
    };
    // `ARGB.colorFromFloat`: each channel `floor(c * 255)`.
    #[allow(clippy::cast_possible_truncation)]
    let channel = |c: f32| ((c * 255.0).floor() as i32) & 0xFF;
    Ok(channel(a) << 24 | channel(r) << 16 | channel(g) << 8 | channel(b))
}

fn decode_style<O: Ops>(r: &MapReader<'_, '_, O>, depth: usize) -> Result<Style> {
    let ops = r.ops();
    let color = r
        .opt::<String>("color")?
        .map(|text| {
            TextColor::parse(&text).ok_or_else(|| Error::invalid(format!("invalid color {text}")))
        })
        .transpose()?;
    let shadow_color = r
        .get("shadow_color")
        .map(|value| decode_argb(ops, value).map_err(|e| e.at("shadow_color")))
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
        shadow_color,
        bold: r.opt("bold")?,
        italic: r.opt("italic")?,
        underlined: r.opt("underlined")?,
        strikethrough: r.opt("strikethrough")?,
        obfuscated: r.opt("obfuscated")?,
        click_event,
        hover_event,
        insertion: r.opt("insertion")?,
        font: r.opt("font")?,
    })
}

/// `text`, unless the checks of a client's stack are in force and refuse it.
fn readable(text: String, check: fn(&dyn ClientChecks, &str) -> bool) -> Result<String> {
    strict::spend(text.len())?;
    match strict::checks() {
        Some(checks) if !check(checks, &text) => {
            Err(Error::invalid(format!("cannot be read: {text}")))
        }
        _ => Ok(text),
    }
}

/// [`readable`] for `ExtraCodecs.CHAT_STRING`.
fn chat_text(text: String) -> Result<String> {
    readable(text, |_, text| strict::is_chat_text(text))
}

fn decode_click<O: Ops>(ops: &O, value: &O::Value) -> Result<ClickEvent> {
    let r = MapReader::new(ops, value)?;
    let action = r.req::<String>("action")?;
    Ok(match action.as_str() {
        "open_url" => {
            ClickEvent::OpenUrl(readable(r.req("url")?, |checks, text| checks.link(text))?)
        }
        "run_command" => ClickEvent::RunCommand(chat_text(r.req("command")?)?),
        "suggest_command" => ClickEvent::SuggestCommand(chat_text(r.req("command")?)?),
        "change_page" => {
            let page: i32 = r.req("page")?;
            if page <= 0 {
                return Err(Error::invalid(format!("value must be positive: {page}")));
            }
            ClickEvent::ChangePage(page)
        }
        "copy_to_clipboard" => ClickEvent::CopyToClipboard(r.req("value")?),
        "show_dialog" => {
            let dialog = r
                .get("dialog")
                .ok_or_else(|| Error::invalid("no key dialog"))?;
            ClickEvent::ShowDialog(if let Some(name) = ops.get_string(dialog) {
                let id = Identifier::parse(name).map_err(|e| Error::invalid(e.to_string()))?;
                if plank_data::registry::id_in_version("minecraft:dialog", id.as_str()).is_none() {
                    return Err(Error::invalid(format!(
                        "unknown element {id} of minecraft:dialog"
                    )));
                }
                DialogRef::Reference(id)
            } else {
                if strict::checks().is_some() {
                    return Err(Error::unsupported("a dialog written out in a text"));
                }
                DialogRef::Inline(Box::new(decode_nbt(ops, dialog)?))
            })
        }
        "custom" => ClickEvent::Custom {
            id: r.req("id")?,
            payload: r
                .get("payload")
                .map(|value| decode_nbt(ops, value).map(Box::new))
                .transpose()
                .map_err(|e| e.at("payload"))?,
        },
        other => return Err(Error::invalid(format!("unknown click action {other}"))),
    })
}

/// The item named `name` when the running version's item registry knows it: the `show_item`
/// hover event holds `ItemStackTemplate` whose `Item.CODEC` resolves in the running version.
fn item_in_version(name: &str) -> Option<ItemId> {
    let id = Identifier::parse(name).ok()?;
    let raw = plank_data::registry::id_in_version("minecraft:item", id.as_str())?;
    ItemId::from_raw(raw)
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
        "show_item" => {
            let item: ItemId = r.req("id")?;
            let count: i32 = r.def("count", 1)?;
            check_int(count, 1, 99).map_err(|e| e.at("count"))?;
            let patch = match r.get("components") {
                Some(value) => {
                    ComponentPatch::decode(ops, value).map_err(|e| e.at("components"))?
                }
                None => ComponentPatch::EMPTY,
            };
            let components = if patch.is_empty() {
                None
            } else {
                Some(Box::new(tag_to_nbt_value(&patch.encode(&NbtOps)?)))
            };
            HoverEvent::ShowItem {
                id: Identifier::parse(item.name()).map_err(|e| Error::invalid(e.to_string()))?,
                count,
                components,
            }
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

    fn round_trip_json(value: &serde_json::Value) -> TextComponent {
        plank_mojang::testing::install_registries().expect("official server jar");
        let text = Text::decode(&JsonOps, value);
        assert!(text.is_ok(), "{value}: {text:?}");
        let text = text.unwrap_or_else(|_| Text::literal(""));
        assert!(matches!(text, Text::Component(_)), "{value}: kept raw");
        assert_eq!(text.encode(&JsonOps).ok(), Some(value.clone()));
        let nbt = text.encode(&NbtOps).unwrap_or(Tag::Byte(0));
        assert_eq!(Text::decode(&NbtOps, &nbt).ok().as_ref(), Some(&text));
        assert!(text.encode(&HashOps).is_ok(), "{value}: not hashable");
        let mut bytes = Vec::new();
        assert!(text.write(&mut Writer::new(&mut bytes)).is_ok());
        assert_eq!(
            Text::read(&mut Reader::new(&bytes)).ok().as_ref(),
            Some(&text)
        );
        text.component().cloned().unwrap_or_default()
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
    fn every_content_type_round_trips() {
        let keybind = round_trip_json(&json!({"keybind": "key.jump", "bold": true}));
        assert_eq!(keybind.content, Content::Keybind("key.jump".into()));
        round_trip_json(&json!({"score": {"name": "*", "objective": "kills"}}));
        round_trip_json(&json!({"selector": "@a", "separator": "|"}));
        round_trip_json(&json!({"nbt": "Items[0]", "interpret": true, "entity": "@s"}));
        round_trip_json(&json!({"nbt": "a", "block": "~ ~1 ~", "plain": true}));
        round_trip_json(&json!({"nbt": "a", "storage": "minecraft:x"}));
        round_trip_json(&json!({"sprite": "minecraft:block/stone"}));
        round_trip_json(
            &json!({"atlas": "minecraft:items", "sprite": "minecraft:item/apple", "fallback": "x"}),
        );
        round_trip_json(&json!({"player": {"name": "Notch"}, "hat": false}));
        // Explicit types.
        let typed = Text::decode(&JsonOps, &json!({"type": "keybind", "keybind": "key.use"}));
        assert!(matches!(typed, Ok(Text::Component(_))));
        let typed = Text::decode(
            &JsonOps,
            &json!({"type": "object", "object": "atlas", "sprite": "a"}),
        );
        assert!(matches!(typed, Ok(Text::Component(_))));
        assert!(Text::decode(&JsonOps, &json!({"type": "nope", "text": "a"})).is_err());
        assert!(Text::decode(&JsonOps, &json!({"nbt": "a"})).is_err());
    }

    /// The item of a `show_item` hover event follows the running version's item registry:
    /// 26.3 refuses a name only 26.4 has when decoding and when encoding, 26.4 accepts it.
    #[test]
    fn show_item_hover_item_follows_the_running_version() {
        let value = json!({"text": "a", "hover_event": {
            "action": "show_item", "id": "minecraft:ice_ball"
        }});
        let text = Text::from(TextComponent {
            content: Content::Text("a".into()),
            style: Style {
                hover_event: Some(HoverEvent::ShowItem {
                    id: Identifier::parse("minecraft:ice_ball").unwrap(),
                    count: 1,
                    components: None,
                }),
                ..Style::default()
            },
            extra: Vec::new(),
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            assert!(Text::decode(&JsonOps, &value).is_err());
            assert!(
                text.encode(&JsonOps).is_err(),
                "26.3 refuses to encode an item only 26.4 has"
            );
            assert!(text.encode(&NbtOps).is_err());
            assert!(text.encode(&HashOps).is_err());
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let decoded = Text::decode(&JsonOps, &value).unwrap();
            assert_eq!(decoded.encode(&JsonOps).ok(), Some(value));
            assert!(text.encode(&JsonOps).is_ok());
            assert!(text.encode(&NbtOps).is_ok());
            assert!(text.encode(&HashOps).is_ok());
        });
    }

    #[test]
    fn style_fields_and_events_round_trip() {
        round_trip_json(
            &json!({"text": "a", "font": "minecraft:alt", "shadow_color": -16_777_216}),
        );
        round_trip_json(
            &json!({"text": "a", "click_event": {"action": "show_dialog", "dialog": "minecraft:server_links"}}),
        );
        round_trip_json(
            &json!({"text": "a", "click_event": {"action": "custom", "id": "minecraft:x", "payload": {"a": 1}}}),
        );
        round_trip_json(
            &json!({"text": "a", "click_event": {"action": "show_dialog", "dialog": {"type": "minecraft:notice", "title": "T"}}}),
        );
        let item = round_trip_json(&json!({"text": "a", "hover_event": {
            "action": "show_item", "id": "minecraft:diamond_sword", "count": 2,
            "components": {"minecraft:damage": 3, "minecraft:unbreakable": {}}
        }}));
        assert!(matches!(
            item.style.hover_event,
            Some(HoverEvent::ShowItem { .. })
        ));
        round_trip_json(
            &json!({"text": "a", "hover_event": {"action": "show_item", "id": "minecraft:stone"}}),
        );
        // Shadow colors may be given as four floats.
        let floats = Text::decode(
            &JsonOps,
            &json!({"text": "a", "shadow_color": [1.0, 0.0, 0.0, 1.0]}),
        );
        assert_eq!(
            floats
                .ok()
                .and_then(|t| t.component().and_then(|c| c.style.shadow_color)),
            Some(0xFFFF_0000_u32.cast_signed())
        );
        assert!(
            Text::decode(
                &JsonOps,
                &json!({"text": "a", "click_event": {"action": "open_file", "path": "x"}})
            )
            .is_err()
        );
        assert!(Text::decode(&JsonOps, &json!({"text": "a", "click_event": {"action": "show_dialog", "dialog": "minecraft:nope"}})).is_err());
        assert!(
            Text::decode(
                &JsonOps,
                &json!({"text": "a", "hover_event": {"action": "show_item", "id": "minecraft:air"}})
            )
            .is_err()
        );
    }

    #[test]
    fn unsupported_item_data_is_kept_raw() {
        let value = json!({"text": "a", "hover_event": {
            "action": "show_item", "id": "minecraft:stone",
            "components": {"minecraft:can_break": {"predicates": {"minecraft:damage": {}}}}
        }});
        let text = Text::decode(&JsonOps, &value).unwrap_or_else(|_| Text::literal(""));
        assert!(matches!(text, Text::Raw(_)));
        assert_eq!(text.encode(&JsonOps).ok(), Some(value));
        assert!(text.encode(&HashOps).is_err());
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
