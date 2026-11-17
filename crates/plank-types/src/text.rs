//! Chat/text components: the rich text model used for chat, MOTDs, disconnect reasons, etc.
//!
//! This module only models components and their JSON form. The NBT form used in-game is
//! produced by `plank-protocol`, which owns wire formats.

use serde_json::{Map, Value};
use uuid::Uuid;

use crate::Identifier;

/// A text component: some content, an optional style and child components (`extra`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextComponent {
    /// What this component displays.
    pub content: Content,
    /// Formatting applied to this component and inherited by its children.
    pub style: Style,
    /// Child components appended after this one.
    pub extra: Vec<TextComponent>,
}

/// The content of a [`TextComponent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// Literal text.
    Text(String),
    /// A translation key resolved by the client, with arguments.
    Translatable {
        /// Translation key, e.g. `disconnect.timeout`.
        key: String,
        /// Arguments substituted into the translation.
        args: Vec<TranslationArg>,
        /// Text shown when the client does not know the key.
        fallback: Option<String>,
    },
}

/// An argument of a translatable component (vanilla `TranslatableContents.args`): a component
/// or a primitive number, which vanilla keeps as is and sends as a number (NBT numeric tag,
/// JSON number). String arguments are plain text components: both have the same wire form.
#[derive(Debug, Clone)]
#[allow(
    clippy::large_enum_variant,
    reason = "almost every argument is a component; boxing would allocate for each one"
)]
pub enum TranslationArg {
    /// A component (or a string, as plain text).
    Component(TextComponent),
    /// A Java `Byte` (also what a `Boolean` becomes in NBT).
    Byte(i8),
    /// A Java `Short`.
    Short(i16),
    /// A Java `Integer`.
    Int(i32),
    /// A Java `Long`.
    Long(i64),
    /// A Java `Float`.
    Float(f32),
    /// A Java `Double`.
    Double(f64),
}

impl TranslationArg {
    /// The component, if this argument is one.
    pub fn as_component(&self) -> Option<&TextComponent> {
        match self {
            Self::Component(component) => Some(component),
            _ => None,
        }
    }

    /// The plain text of the argument: a component's [`TextComponent::to_plain_string`], a
    /// number's Rust display form (logs only; not Java's `Float.toString`).
    pub fn to_plain_string(&self) -> String {
        match self {
            Self::Component(component) => component.to_plain_string(),
            Self::Byte(v) => v.to_string(),
            Self::Short(v) => v.to_string(),
            Self::Int(v) => v.to_string(),
            Self::Long(v) => v.to_string(),
            Self::Float(v) => v.to_string(),
            Self::Double(v) => v.to_string(),
        }
    }

    fn to_json(&self) -> Value {
        // Floats go through their shortest decimal form, like Gson prints a Java `Float`.
        let float = |text: String| {
            text.parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map_or(Value::Null, Value::Number)
        };
        match self {
            Self::Component(component) => component.to_json(),
            Self::Byte(v) => Value::from(*v),
            Self::Short(v) => Value::from(*v),
            Self::Int(v) => Value::from(*v),
            Self::Long(v) => Value::from(*v),
            Self::Float(v) => float(v.to_string()),
            Self::Double(v) => float(v.to_string()),
        }
    }
}

/// Numbers compare by bit pattern, so equality is reflexive (and `Eq` holds).
impl PartialEq for TranslationArg {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Component(a), Self::Component(b)) => a == b,
            (Self::Byte(a), Self::Byte(b)) => a == b,
            (Self::Short(a), Self::Short(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Long(a), Self::Long(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Double(a), Self::Double(b)) => a.to_bits() == b.to_bits(),
            _ => false,
        }
    }
}

impl Eq for TranslationArg {}

impl From<TextComponent> for TranslationArg {
    fn from(component: TextComponent) -> Self {
        Self::Component(component)
    }
}

impl From<&str> for TranslationArg {
    fn from(text: &str) -> Self {
        Self::Component(TextComponent::text(text))
    }
}

impl From<String> for TranslationArg {
    fn from(text: String) -> Self {
        Self::Component(TextComponent::text(text))
    }
}

impl From<i32> for TranslationArg {
    fn from(value: i32) -> Self {
        Self::Int(value)
    }
}

impl From<i64> for TranslationArg {
    fn from(value: i64) -> Self {
        Self::Long(value)
    }
}

impl From<f32> for TranslationArg {
    fn from(value: f32) -> Self {
        Self::Float(value)
    }
}

impl From<f64> for TranslationArg {
    fn from(value: f64) -> Self {
        Self::Double(value)
    }
}

impl Default for Content {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

/// Formatting and interactivity of a [`TextComponent`]. `None` means "inherit from the parent".
///
/// Fields follow vanilla's `Style` codec order. `shadow_color` and `font` are not modelled yet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Style {
    /// Text color.
    pub color: Option<TextColor>,
    /// Bold.
    pub bold: Option<bool>,
    /// Italic.
    pub italic: Option<bool>,
    /// Underlined.
    pub underlined: Option<bool>,
    /// Strikethrough.
    pub strikethrough: Option<bool>,
    /// Obfuscated ("magic") text.
    pub obfuscated: Option<bool>,
    /// What happens when the text is clicked.
    pub click_event: Option<ClickEvent>,
    /// What is shown while the mouse hovers over the text.
    pub hover_event: Option<HoverEvent>,
    /// Text inserted into the chat input when the text is shift-clicked.
    pub insertion: Option<String>,
}

impl Style {
    /// Whether no formatting is set at all.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A click action of a [`Style`] (vanilla `ClickEvent`). Only the actions a server may send
/// with plain values are modelled; `show_dialog` and `custom` (registry or NBT payloads) are not
/// yet, and `open_file` is client-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickEvent {
    /// `open_url`: opens a URL after confirmation.
    OpenUrl(String),
    /// `run_command`: runs a command (or sends a chat message) as the clicking player.
    RunCommand(String),
    /// `suggest_command`: replaces the chat input with the text.
    SuggestCommand(String),
    /// `change_page`: turns a book to a page (1-based).
    ChangePage(i32),
    /// `copy_to_clipboard`: copies the text to the clipboard.
    CopyToClipboard(String),
}

impl ClickEvent {
    /// The serialized action name, e.g. `suggest_command`.
    pub const fn action(&self) -> &'static str {
        match self {
            Self::OpenUrl(_) => "open_url",
            Self::RunCommand(_) => "run_command",
            Self::SuggestCommand(_) => "suggest_command",
            Self::ChangePage(_) => "change_page",
            Self::CopyToClipboard(_) => "copy_to_clipboard",
        }
    }
}

/// A hover action of a [`Style`] (vanilla `HoverEvent`). `show_item` (an item stack) is not
/// modelled yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoverEvent {
    /// `show_text`: shows a component.
    ShowText(Box<TextComponent>),
    /// `show_entity`: shows an entity's name, type and UUID.
    ShowEntity {
        /// Entity type, e.g. `minecraft:player`.
        entity_type: Identifier,
        /// Entity UUID.
        uuid: Uuid,
        /// Display name, if any.
        name: Option<Box<TextComponent>>,
    },
}

impl HoverEvent {
    /// The serialized action name, e.g. `show_entity`.
    pub const fn action(&self) -> &'static str {
        match self {
            Self::ShowText(_) => "show_text",
            Self::ShowEntity { .. } => "show_entity",
        }
    }
}

/// The four big-endian 32-bit words of a UUID, as vanilla's `UUIDUtil.CODEC` writes them (an
/// int array).
pub fn uuid_to_ints(uuid: Uuid) -> [i32; 4] {
    let value = uuid.as_u128();
    // Taking 32-bit slices of the 128-bit value is the intent.
    #[allow(clippy::cast_possible_truncation)]
    let word = |shift: u32| ((value >> shift) as u32).cast_signed();
    [word(96), word(64), word(32), word(0)]
}

/// The inverse of [`uuid_to_ints`].
pub fn uuid_from_ints(ints: [i32; 4]) -> Uuid {
    let word = |i: usize| u128::from(ints[i].cast_unsigned());
    Uuid::from_u128(word(0) << 96 | word(1) << 64 | word(2) << 32 | word(3))
}

/// A text color: one of the 16 legacy named colors or an arbitrary RGB value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextColor {
    /// A legacy named color.
    Named(NamedColor),
    /// A 24-bit RGB color.
    Rgb(u32),
}

/// The 16 legacy chat colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)] // names are self-describing
pub enum NamedColor {
    Black,
    DarkBlue,
    DarkGreen,
    DarkAqua,
    DarkRed,
    DarkPurple,
    Gold,
    Gray,
    DarkGray,
    Blue,
    Green,
    Aqua,
    Red,
    LightPurple,
    Yellow,
    White,
}

impl NamedColor {
    /// Every named color, in legacy id order.
    pub const ALL: [Self; 16] = [
        Self::Black,
        Self::DarkBlue,
        Self::DarkGreen,
        Self::DarkAqua,
        Self::DarkRed,
        Self::DarkPurple,
        Self::Gold,
        Self::Gray,
        Self::DarkGray,
        Self::Blue,
        Self::Green,
        Self::Aqua,
        Self::Red,
        Self::LightPurple,
        Self::Yellow,
        Self::White,
    ];

    /// The serialized name, e.g. `dark_red`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Black => "black",
            Self::DarkBlue => "dark_blue",
            Self::DarkGreen => "dark_green",
            Self::DarkAqua => "dark_aqua",
            Self::DarkRed => "dark_red",
            Self::DarkPurple => "dark_purple",
            Self::Gold => "gold",
            Self::Gray => "gray",
            Self::DarkGray => "dark_gray",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Aqua => "aqua",
            Self::Red => "red",
            Self::LightPurple => "light_purple",
            Self::Yellow => "yellow",
            Self::White => "white",
        }
    }

    /// The color with the serialized name `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|color| color.name() == name)
    }
}

impl TextColor {
    /// The serialized form: a color name or `#RRGGBB`.
    pub fn serialized(self) -> String {
        match self {
            Self::Named(named) => named.name().to_owned(),
            Self::Rgb(rgb) => format!("#{:06X}", rgb & 0x00FF_FFFF),
        }
    }

    /// Parses the serialized form: a color name or `#` followed by at most 24 bits of hex (like
    /// vanilla `TextColor.parseColor`).
    pub fn parse(text: &str) -> Option<Self> {
        if let Some(hex) = text.strip_prefix('#') {
            if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let rgb = u32::from_str_radix(hex, 16).ok()?;
            return (rgb <= 0x00FF_FFFF).then_some(Self::Rgb(rgb));
        }
        NamedColor::from_name(text).map(Self::Named)
    }
}

impl TextComponent {
    /// A literal text component with no style.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: Content::Text(text.into()),
            ..Self::default()
        }
    }

    /// A translatable component with component arguments.
    pub fn translatable(key: impl Into<String>, args: Vec<TextComponent>) -> Self {
        Self::translatable_with(key, args.into_iter().map(TranslationArg::from).collect())
    }

    /// A translatable component with arguments that may be numbers (vanilla passes ints,
    /// floats... as is, e.g. `commands.list.players`).
    pub fn translatable_with(key: impl Into<String>, args: Vec<TranslationArg>) -> Self {
        Self {
            content: Content::Translatable {
                key: key.into(),
                args,
                fallback: None,
            },
            ..Self::default()
        }
    }

    /// Sets the color (builder style).
    #[must_use]
    pub fn color(mut self, color: TextColor) -> Self {
        self.style.color = Some(color);
        self
    }

    /// Sets the text inserted into the chat input on shift-click (builder style).
    #[must_use]
    pub fn insertion(mut self, text: impl Into<String>) -> Self {
        self.style.insertion = Some(text.into());
        self
    }

    /// Sets the click event (builder style).
    #[must_use]
    pub fn click(mut self, event: ClickEvent) -> Self {
        self.style.click_event = Some(event);
        self
    }

    /// Sets the hover event (builder style).
    #[must_use]
    pub fn hover(mut self, event: HoverEvent) -> Self {
        self.style.hover_event = Some(event);
        self
    }

    /// Appends a child component (builder style).
    #[must_use]
    pub fn append(mut self, child: TextComponent) -> Self {
        self.extra.push(child);
        self
    }

    /// Whether this component is plain literal text: no style and no children.
    ///
    /// Vanilla serializes such components as a bare string instead of an object.
    pub fn is_plain_text(&self) -> bool {
        matches!(self.content, Content::Text(_)) && self.style.is_empty() && self.extra.is_empty()
    }

    /// The concatenated literal text of this component and its children, ignoring styles and
    /// using translation keys for translatable content. Useful for logs.
    pub fn to_plain_string(&self) -> String {
        let mut out = String::new();
        self.write_plain(&mut out);
        out
    }

    fn write_plain(&self, out: &mut String) {
        match &self.content {
            Content::Text(text) => out.push_str(text),
            Content::Translatable { key, .. } => out.push_str(key),
        }
        for child in &self.extra {
            child.write_plain(out);
        }
    }

    /// Serializes to the JSON form vanilla uses (status MOTD, login disconnect).
    pub fn to_json(&self) -> Value {
        if let (true, Content::Text(text)) = (self.is_plain_text(), &self.content) {
            return Value::String(text.clone());
        }
        let mut map = Map::new();
        match &self.content {
            Content::Text(text) => {
                map.insert("text".into(), Value::String(text.clone()));
            }
            Content::Translatable {
                key,
                args,
                fallback,
            } => {
                map.insert("translate".into(), Value::String(key.clone()));
                if let Some(fallback) = fallback {
                    map.insert("fallback".into(), Value::String(fallback.clone()));
                }
                if !args.is_empty() {
                    map.insert(
                        "with".into(),
                        Value::Array(args.iter().map(TranslationArg::to_json).collect()),
                    );
                }
            }
        }
        self.style.write_json(&mut map);
        if !self.extra.is_empty() {
            map.insert(
                "extra".into(),
                Value::Array(self.extra.iter().map(Self::to_json).collect()),
            );
        }
        Value::Object(map)
    }
}

impl Style {
    fn write_json(&self, map: &mut Map<String, Value>) {
        if let Some(color) = self.color {
            map.insert("color".into(), Value::String(color.serialized()));
        }
        for (name, value) in self.flags() {
            if let Some(value) = value {
                map.insert(name.into(), Value::Bool(value));
            }
        }
        if let Some(event) = &self.click_event {
            let mut click = Map::new();
            click.insert("action".into(), Value::String(event.action().into()));
            match event {
                ClickEvent::OpenUrl(url) => {
                    click.insert("url".into(), Value::String(url.clone()));
                }
                ClickEvent::RunCommand(command) | ClickEvent::SuggestCommand(command) => {
                    click.insert("command".into(), Value::String(command.clone()));
                }
                ClickEvent::ChangePage(page) => {
                    click.insert("page".into(), Value::from(*page));
                }
                ClickEvent::CopyToClipboard(value) => {
                    click.insert("value".into(), Value::String(value.clone()));
                }
            }
            map.insert("click_event".into(), Value::Object(click));
        }
        if let Some(event) = &self.hover_event {
            let mut hover = Map::new();
            hover.insert("action".into(), Value::String(event.action().into()));
            match event {
                HoverEvent::ShowText(text) => {
                    hover.insert("value".into(), text.to_json());
                }
                HoverEvent::ShowEntity {
                    entity_type,
                    uuid,
                    name,
                } => {
                    hover.insert("id".into(), Value::String(entity_type.to_string()));
                    hover.insert(
                        "uuid".into(),
                        Value::Array(uuid_to_ints(*uuid).into_iter().map(Value::from).collect()),
                    );
                    if let Some(name) = name {
                        hover.insert("name".into(), name.to_json());
                    }
                }
            }
            map.insert("hover_event".into(), Value::Object(hover));
        }
        if let Some(insertion) = &self.insertion {
            map.insert("insertion".into(), Value::String(insertion.clone()));
        }
    }

    /// The boolean style flags with their serialized names, in vanilla's field order.
    pub fn flags(&self) -> [(&'static str, Option<bool>); 5] {
        [
            ("bold", self.bold),
            ("italic", self.italic),
            ("underlined", self.underlined),
            ("strikethrough", self.strikethrough),
            ("obfuscated", self.obfuscated),
        ]
    }
}

impl From<&str> for TextComponent {
    fn from(text: &str) -> Self {
        Self::text(text)
    }
}

impl From<String> for TextComponent {
    fn from(text: String) -> Self {
        Self::text(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_text_is_a_bare_string() {
        assert_eq!(
            TextComponent::text("A Minecraft Server").to_json(),
            json!("A Minecraft Server")
        );
    }

    #[test]
    fn styled_text_is_an_object() {
        let c = TextComponent::text("Hi")
            .color(TextColor::Named(NamedColor::Gold))
            .append(TextComponent::text("!"));
        assert_eq!(
            c.to_json(),
            json!({"text": "Hi", "color": "gold", "extra": ["!"]})
        );
        assert_eq!(c.to_plain_string(), "Hi!");
    }

    #[test]
    fn translatable_with_args() {
        let c = TextComponent::translatable("multiplayer.disconnect.kicked", vec![]);
        assert_eq!(
            c.to_json(),
            json!({"translate": "multiplayer.disconnect.kicked"})
        );
    }

    #[test]
    fn numeric_arguments_are_numbers() {
        let c = TextComponent::translatable_with(
            "commands.setworldspawn.success",
            vec![
                1.into(),
                0.5f32.into(),
                0.1f32.into(),
                "minecraft:overworld".into(),
            ],
        );
        assert_eq!(
            c.to_json(),
            json!({"translate": "commands.setworldspawn.success",
                   "with": [1, 0.5, 0.1, "minecraft:overworld"]})
        );
        assert_eq!(
            TranslationArg::Float(f32::NAN),
            TranslationArg::Float(f32::NAN)
        );
        assert_ne!(TranslationArg::Int(1), TranslationArg::Long(1));
    }

    #[test]
    fn rgb_color_is_hex() {
        assert_eq!(TextColor::Rgb(0x00ff_8800).serialized(), "#FF8800");
    }

    #[test]
    fn colors_parse_back() {
        for named in NamedColor::ALL {
            assert_eq!(
                TextColor::parse(named.name()),
                Some(TextColor::Named(named))
            );
        }
        assert_eq!(
            TextColor::parse("#FF8800"),
            Some(TextColor::Rgb(0x00ff_8800))
        );
        assert_eq!(TextColor::parse("#1000000"), None);
        assert_eq!(TextColor::parse("#-1"), None);
        assert_eq!(TextColor::parse("#"), None);
        assert_eq!(TextColor::parse("pink"), None);
    }

    #[test]
    fn uuid_ints_round_trip() {
        let uuid = Uuid::from_u128(0x2c52_9f98_76bc_3d80_aef8_9634_b44a_ee4b);
        let ints = uuid_to_ints(uuid);
        assert_eq!(ints[0], 0x2c52_9f98);
        assert_eq!(ints[3], 0xb44a_ee4b_u32.cast_signed());
        assert_eq!(uuid_from_ints(ints), uuid);
    }

    #[test]
    fn interactive_style_json() {
        let c = TextComponent::text("Bravo")
            .insertion("Bravo")
            .click(ClickEvent::SuggestCommand("/tell Bravo ".into()))
            .hover(HoverEvent::ShowEntity {
                entity_type: Identifier::minecraft("player").unwrap(),
                uuid: Uuid::from_u128(1),
                name: Some(Box::new(TextComponent::text("Bravo"))),
            });
        assert!(!c.is_plain_text());
        assert_eq!(
            c.to_json(),
            json!({
                "text": "Bravo",
                "click_event": {"action": "suggest_command", "command": "/tell Bravo "},
                "hover_event": {"action": "show_entity", "id": "minecraft:player",
                                "uuid": [0, 0, 0, 1], "name": "Bravo"},
                "insertion": "Bravo",
            })
        );
    }
}
