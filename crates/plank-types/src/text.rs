//! Chat/text components: the rich text model used for chat, MOTDs, disconnect reasons, item
//! names, books and signs.
//!
//! The model covers every content type, style field and event of vanilla 26.3's
//! `ComponentSerialization`: literal, translatable, keybind, score, selector, NBT and object
//! contents; color, shadow color, the five flags, click and hover events, insertion and font.
//! Values the model cannot type without a domain schema are kept as [`NbtValue`] trees in
//! their NBT form: the `custom` click payload, inline `show_dialog` dialogs and the components
//! of a `show_item` hover.
//!
//! This module only models components and their JSON form. The NBT form used in-game is
//! produced by `plank-protocol`, which owns wire formats; the schema-driven codecs of
//! `plank-items` (NBT, JSON and hashing) cover item text.

use serde_json::{Map, Value};
use uuid::Uuid;

use crate::Identifier;
use crate::profile::ResolvableProfile;

/// An NBT value kept inside a text component (a `custom` click payload, an inline dialog, the
/// components of a `show_item` hover). Mirrors the NBT tag kinds; floats compare by bit
/// pattern so equality is reflexive, and compounds compare as maps.
#[derive(Debug, Clone)]
#[allow(missing_docs)] // one variant per NBT tag type
pub enum NbtValue {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    String(String),
    List(Vec<NbtValue>),
    /// Entries in stored order.
    Compound(Vec<(String, NbtValue)>),
    ByteArray(Vec<i8>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl PartialEq for NbtValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Byte(a), Self::Byte(b)) => a == b,
            (Self::Short(a), Self::Short(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Long(a), Self::Long(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Double(a), Self::Double(b)) => a.to_bits() == b.to_bits(),
            (Self::String(a), Self::String(b)) => a == b,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::Compound(a), Self::Compound(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, v)| b.iter().any(|(k2, v2)| k == k2 && v == v2))
            }
            (Self::ByteArray(a), Self::ByteArray(b)) => a == b,
            (Self::IntArray(a), Self::IntArray(b)) => a == b,
            (Self::LongArray(a), Self::LongArray(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for NbtValue {}

impl NbtValue {
    /// The JSON form (vanilla's NBT to JSON conversion: numbers stay numbers, arrays become
    /// lists).
    pub fn to_json(&self) -> Value {
        let float = |text: String| {
            text.parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map_or(Value::Null, Value::Number)
        };
        match self {
            Self::Byte(v) => Value::from(*v),
            Self::Short(v) => Value::from(*v),
            Self::Int(v) => Value::from(*v),
            Self::Long(v) => Value::from(*v),
            Self::Float(v) => float(v.to_string()),
            Self::Double(v) => float(v.to_string()),
            Self::String(s) => Value::String(s.clone()),
            Self::List(items) => Value::Array(items.iter().map(Self::to_json).collect()),
            Self::Compound(entries) => Value::Object(
                entries
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_json()))
                    .collect(),
            ),
            Self::ByteArray(a) => Value::Array(a.iter().map(|v| Value::from(*v)).collect()),
            Self::IntArray(a) => Value::Array(a.iter().map(|v| Value::from(*v)).collect()),
            Self::LongArray(a) => Value::Array(a.iter().map(|v| Value::from(*v)).collect()),
        }
    }
}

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
    /// The key bound to an action, e.g. `key.jump`, shown by the client.
    Keybind(String),
    /// An entity's score (resolved by the server before sending).
    Score {
        /// The score holder: a selector or a name (`*` for the viewer).
        name: String,
        /// The objective.
        objective: String,
    },
    /// The names of the entities an entity selector matches (resolved by the server).
    Selector {
        /// The selector, e.g. `@a[distance=..5]`.
        pattern: String,
        /// Separator between names (`, ` in gray when absent).
        separator: Option<Box<TextComponent>>,
    },
    /// Values read from NBT data (resolved by the server).
    Nbt(Box<NbtContent>),
    /// An inline sprite: an atlas sprite or a player head.
    Object(Box<ObjectContent>),
}

/// The contents of an NBT text component (vanilla `NbtContents`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NbtContent {
    /// The NBT path.
    pub path: String,
    /// Whether each value is read as a text component.
    pub interpret: bool,
    /// Whether values are shown without SNBT formatting.
    pub plain: bool,
    /// Separator between values.
    pub separator: Option<Box<TextComponent>>,
    /// Where the data comes from.
    pub source: DataSource,
}

/// The data source of an [`NbtContent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataSource {
    /// `entity`: an entity selector.
    Entity(String),
    /// `block`: block coordinates, e.g. `~ ~1 ~`.
    Block(String),
    /// `storage`: a command storage id.
    Storage(Identifier),
}

impl DataSource {
    /// The serialized source type (also the key of its field).
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Entity(_) => "entity",
            Self::Block(_) => "block",
            Self::Storage(_) => "storage",
        }
    }
}

/// The contents of an object text component (vanilla `ObjectContents`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectContent {
    /// What is drawn.
    pub info: ObjectInfo,
    /// Text shown by clients that cannot draw it.
    pub fallback: Option<Box<TextComponent>>,
}

/// What an object text component draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectInfo {
    /// `atlas`: a sprite of a texture atlas.
    Atlas {
        /// The atlas (default `minecraft:blocks`).
        atlas: Identifier,
        /// The sprite.
        sprite: Identifier,
    },
    /// `player`: a player's head.
    Player {
        /// The player.
        player: ResolvableProfile,
        /// Whether the hat layer is drawn (default true).
        hat: bool,
    },
}

impl ObjectInfo {
    /// The serialized object type.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Atlas { .. } => "atlas",
            Self::Player { .. } => "player",
        }
    }

    /// The default atlas of [`ObjectInfo::Atlas`].
    pub fn default_atlas() -> Identifier {
        Identifier::minecraft("blocks").unwrap_or_else(|_| unreachable!("valid identifier"))
    }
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

impl Content {
    /// Appends a plain-text approximation of the content (logs and consoles): literal text,
    /// the translation key, the keybind name, the selector pattern, the object's fallback;
    /// nothing for scores and NBT values, which need resolving.
    pub fn write_plain(&self, out: &mut String) {
        match self {
            Self::Text(text) => out.push_str(text),
            Self::Translatable { key, .. } | Self::Keybind(key) => out.push_str(key),
            Self::Selector { pattern, .. } => out.push_str(pattern),
            Self::Score { .. } | Self::Nbt(_) => {}
            Self::Object(object) => {
                if let Some(fallback) = &object.fallback {
                    fallback.write_plain(out);
                }
            }
        }
    }
}

/// Formatting and interactivity of a [`TextComponent`]. `None` means "inherit from the parent".
///
/// Fields follow vanilla's `Style` codec order (`font` comes last).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Style {
    /// Text color.
    pub color: Option<TextColor>,
    /// Shadow color as ARGB.
    pub shadow_color: Option<i32>,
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
    /// The font, e.g. `minecraft:alt`.
    pub font: Option<Identifier>,
}

impl Style {
    /// Whether no formatting is set at all.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A click action of a [`Style`] (vanilla `ClickEvent`): every action a server may send
/// (`open_file` is client-only and refused by vanilla's codec).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickEvent {
    /// `show_dialog`: opens a dialog.
    ShowDialog(DialogRef),
    /// `custom`: sends a `custom_click_action` packet back to the server.
    Custom {
        /// The action id.
        id: Identifier,
        /// An optional payload.
        payload: Option<Box<NbtValue>>,
    },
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
            Self::ShowDialog(_) => "show_dialog",
            Self::Custom { .. } => "custom",
        }
    }
}

/// The dialog of a `show_dialog` click event: a `minecraft:dialog` entry or an inline dialog
/// (kept in its NBT form).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogRef {
    /// A registered dialog.
    Reference(Identifier),
    /// An inline dialog definition.
    Inline(Box<NbtValue>),
}

/// A hover action of a [`Style`] (vanilla `HoverEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoverEvent {
    /// `show_text`: shows a component.
    ShowText(Box<TextComponent>),
    /// `show_item`: shows an item's tooltip (vanilla `ItemStackTemplate` fields).
    ShowItem {
        /// The item id.
        id: Identifier,
        /// The count (1..=99).
        count: i32,
        /// The component patch in its NBT form (a compound keyed by component id), if any.
        components: Option<Box<NbtValue>>,
    },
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
            Self::ShowItem { .. } => "show_item",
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

    /// Parses legacy `§` formatting into styles, as Paper turns the MOTD string into a
    /// component (`LegacyComponentSerializer.legacySection()`): `§0`–`§f` colours, `§k`–`§o`
    /// decorations and `§r` reset. Only lowercase codes count; an unknown code stays literal
    /// text, and text without a code is one plain component.
    ///
    /// The serializer reads the string from the end: a colour only fills an absent one and a
    /// code that follows a colour (or reset) is dropped until text follows it, so the result
    /// renders like the legacy string.
    pub fn from_legacy_section(input: &str) -> Self {
        let chars: Vec<char> = input.chars().collect();
        if chars.len() < 2 {
            return Self::text(input);
        }
        let mut parts: Vec<Self> = Vec::new();
        let mut current: Option<Self> = None;
        let mut reset = false;
        let mut pos = chars.len();
        let mut next = last_legacy_code(&chars, chars.len() - 2);
        while let Some(at) = next {
            if let Some(format) = legacy_format(chars[at + 1]) {
                let from = at + 2;
                if from != pos {
                    if let Some(previous) = current.take() {
                        current = Some(if reset {
                            parts.push(previous);
                            reset = false;
                            Self::default()
                        } else {
                            Self::default().append(previous)
                        });
                    } else {
                        current = Some(Self::default());
                    }
                    if let Some(cur) = current.as_mut() {
                        cur.content = Content::Text(chars[from..pos].iter().collect());
                    }
                } else if current.is_none() {
                    current = Some(Self::default());
                }
                if !reset && let Some(cur) = current.as_mut() {
                    reset = apply_legacy_format(cur, format);
                }
                pos = at;
            }
            next = if at == 0 {
                None
            } else {
                last_legacy_code(&chars, at - 1)
            };
        }
        if let Some(cur) = current {
            parts.push(cur);
        }
        if parts.len() == 1 && pos == 0 {
            return parts.remove(0);
        }
        parts.reverse();
        let mut root = Self::text(chars[..pos].iter().collect::<String>());
        root.extra = parts;
        root
    }

    fn write_plain(&self, out: &mut String) {
        self.content.write_plain(out);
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
            Content::Keybind(key) => {
                map.insert("keybind".into(), Value::String(key.clone()));
            }
            Content::Score { name, objective } => {
                let mut score = Map::new();
                score.insert("name".into(), Value::String(name.clone()));
                score.insert("objective".into(), Value::String(objective.clone()));
                map.insert("score".into(), Value::Object(score));
            }
            Content::Selector { pattern, separator } => {
                map.insert("selector".into(), Value::String(pattern.clone()));
                if let Some(separator) = separator {
                    map.insert("separator".into(), separator.to_json());
                }
            }
            Content::Nbt(nbt) => {
                map.insert("nbt".into(), Value::String(nbt.path.clone()));
                if nbt.interpret {
                    map.insert("interpret".into(), Value::Bool(true));
                }
                if nbt.plain {
                    map.insert("plain".into(), Value::Bool(true));
                }
                if let Some(separator) = &nbt.separator {
                    map.insert("separator".into(), separator.to_json());
                }
                let value = match &nbt.source {
                    DataSource::Entity(s) | DataSource::Block(s) => s.clone(),
                    DataSource::Storage(id) => id.to_string(),
                };
                map.insert(nbt.source.kind().into(), Value::String(value));
            }
            Content::Object(object) => {
                match &object.info {
                    ObjectInfo::Atlas { atlas, sprite } => {
                        if *atlas != ObjectInfo::default_atlas() {
                            map.insert("atlas".into(), Value::String(atlas.to_string()));
                        }
                        map.insert("sprite".into(), Value::String(sprite.to_string()));
                    }
                    ObjectInfo::Player { player, hat } => {
                        map.insert("player".into(), player.to_nbt_value().to_json());
                        if !hat {
                            map.insert("hat".into(), Value::Bool(false));
                        }
                    }
                }
                if let Some(fallback) = &object.fallback {
                    map.insert("fallback".into(), fallback.to_json());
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

/// One legacy formatting code.
enum LegacyFormat {
    /// A colour (`§0`–`§f`).
    Color(NamedColor),
    /// A decoration (`§k`–`§o`).
    Decoration(LegacyDecoration),
    /// `§r`.
    Reset,
}

/// A legacy decoration code.
enum LegacyDecoration {
    Obfuscated,
    Bold,
    Strikethrough,
    Italic,
    Underlined,
}

/// The last `§` at or before `from`.
fn last_legacy_code(chars: &[char], from: usize) -> Option<usize> {
    (0..=from).rev().find(|&index| chars[index] == '§')
}

/// The format of a legacy code character, `None` for anything else (including uppercase).
fn legacy_format(code: char) -> Option<LegacyFormat> {
    match code {
        '0'..='9' | 'a'..='f' => {
            let index = code.to_digit(16).unwrap_or(0) as usize;
            Some(LegacyFormat::Color(NamedColor::ALL[index]))
        }
        'k' => Some(LegacyFormat::Decoration(LegacyDecoration::Obfuscated)),
        'l' => Some(LegacyFormat::Decoration(LegacyDecoration::Bold)),
        'm' => Some(LegacyFormat::Decoration(LegacyDecoration::Strikethrough)),
        'n' => Some(LegacyFormat::Decoration(LegacyDecoration::Italic)),
        'o' => Some(LegacyFormat::Decoration(LegacyDecoration::Underlined)),
        'r' => Some(LegacyFormat::Reset),
        _ => None,
    }
}

/// Applies `format` to `component`, returning whether the following text starts a new part
/// (a colour or reset does, a decoration does not).
fn apply_legacy_format(component: &mut TextComponent, format: LegacyFormat) -> bool {
    match format {
        LegacyFormat::Color(color) => {
            if component.style.color.is_none() {
                component.style.color = Some(TextColor::Named(color));
            }
            true
        }
        LegacyFormat::Decoration(decoration) => {
            match decoration {
                LegacyDecoration::Obfuscated => component.style.obfuscated = Some(true),
                LegacyDecoration::Bold => component.style.bold = Some(true),
                LegacyDecoration::Strikethrough => component.style.strikethrough = Some(true),
                LegacyDecoration::Italic => component.style.italic = Some(true),
                LegacyDecoration::Underlined => component.style.underlined = Some(true),
            }
            false
        }
        LegacyFormat::Reset => true,
    }
}

impl Style {
    fn write_json(&self, map: &mut Map<String, Value>) {
        if let Some(color) = self.color {
            map.insert("color".into(), Value::String(color.serialized()));
        }
        if let Some(shadow) = self.shadow_color {
            map.insert("shadow_color".into(), Value::from(shadow));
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
                ClickEvent::ShowDialog(dialog) => {
                    let dialog = match dialog {
                        DialogRef::Reference(id) => Value::String(id.to_string()),
                        DialogRef::Inline(value) => value.to_json(),
                    };
                    click.insert("dialog".into(), dialog);
                }
                ClickEvent::Custom { id, payload } => {
                    click.insert("id".into(), Value::String(id.to_string()));
                    if let Some(payload) = payload {
                        click.insert("payload".into(), payload.to_json());
                    }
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
                HoverEvent::ShowItem {
                    id,
                    count,
                    components,
                } => {
                    hover.insert("id".into(), Value::String(id.to_string()));
                    if *count != 1 {
                        hover.insert("count".into(), Value::from(*count));
                    }
                    if let Some(components) = components {
                        hover.insert("components".into(), components.to_json());
                    }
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
        if let Some(font) = &self.font {
            map.insert("font".into(), Value::String(font.to_string()));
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
    fn legacy_section_codes_become_styles() {
        // One code: a single styled component, no wrapper.
        let green = TextComponent::from_legacy_section("§aHello");
        assert_eq!(green.to_plain_string(), "Hello");
        assert_eq!(green.style.color, Some(TextColor::Named(NamedColor::Green)));
        assert_eq!(green.to_json(), json!({"text": "Hello", "color": "green"}));
        // A decoration after a colour is kept on the same part; the colour stays.
        let both = TextComponent::from_legacy_section("§a§lHello");
        assert_eq!(both.style.color, Some(TextColor::Named(NamedColor::Green)));
        assert_eq!(both.style.bold, Some(true));
        // Text before a code and a second code split into a wrapper with parts.
        let split = TextComponent::from_legacy_section("A §cRed §lBold");
        assert_eq!(split.to_plain_string(), "A Red Bold");
        assert_eq!(split.to_json()["text"], "A ");
        let red = &split.extra[0];
        assert_eq!(red.style.color, Some(TextColor::Named(NamedColor::Red)));
        assert_eq!(red.extra[0].style.bold, Some(true));
        // §r resets; an unknown or uppercase code and a trailing § stay literal.
        let reset = TextComponent::from_legacy_section("§aA§rB");
        assert_eq!(reset.to_plain_string(), "AB");
        assert_eq!(reset.extra[1].style, Style::default(), "{reset:?}");
        for literal in ["§z", "§A", "plain §", "no codes"] {
            assert_eq!(
                TextComponent::from_legacy_section(literal),
                TextComponent::text(literal)
            );
        }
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

    #[test]
    fn every_content_type_has_a_json_form() {
        let content = |content: Content| TextComponent {
            content,
            ..TextComponent::default()
        };
        assert_eq!(
            content(Content::Keybind("key.jump".into())).to_json(),
            json!({"keybind": "key.jump"})
        );
        assert_eq!(
            content(Content::Score {
                name: "*".into(),
                objective: "o".into()
            })
            .to_json(),
            json!({"score": {"name": "*", "objective": "o"}})
        );
        let nbt = content(Content::Nbt(Box::new(NbtContent {
            path: "a".into(),
            interpret: true,
            plain: false,
            separator: None,
            source: DataSource::Block("~ ~ ~".into()),
        })));
        assert_eq!(
            nbt.to_json(),
            json!({"nbt": "a", "interpret": true, "block": "~ ~ ~"})
        );
        assert_eq!(nbt.to_plain_string(), "");
        let head = content(Content::Object(Box::new(ObjectContent {
            info: ObjectInfo::Player {
                player: ResolvableProfile::named("Notch"),
                hat: true,
            },
            fallback: Some(Box::new(TextComponent::text("Notch"))),
        })));
        assert_eq!(
            head.to_json(),
            json!({"player": {"name": "Notch"}, "fallback": "Notch"})
        );
        assert_eq!(head.to_plain_string(), "Notch");
        let mut styled = TextComponent::text("x").click(ClickEvent::Custom {
            id: Identifier::minecraft("ping").unwrap(),
            payload: Some(Box::new(NbtValue::Compound(vec![(
                "a".into(),
                NbtValue::Int(1),
            )]))),
        });
        styled.style.font = Some(Identifier::minecraft("alt").unwrap());
        styled.style.shadow_color = Some(-1);
        assert_eq!(
            styled.to_json(),
            json!({"text": "x", "shadow_color": -1, "font": "minecraft:alt",
                   "click_event": {"action": "custom", "id": "minecraft:ping", "payload": {"a": 1}}})
        );
    }

    #[test]
    fn nbt_values_compare_compounds_as_maps() {
        let a = NbtValue::Compound(vec![
            ("x".into(), NbtValue::Int(1)),
            ("y".into(), NbtValue::Float(f32::NAN)),
        ]);
        let b = NbtValue::Compound(vec![
            ("y".into(), NbtValue::Float(f32::NAN)),
            ("x".into(), NbtValue::Int(1)),
        ]);
        assert_eq!(a, b);
        assert_ne!(NbtValue::Int(1), NbtValue::Long(1));
    }

    #[test]
    fn profiles_convert_to_and_from_nbt_trees() {
        let named = ResolvableProfile::named("Notch");
        assert_eq!(
            ResolvableProfile::from_nbt_value(&named.to_nbt_value()),
            Some(named)
        );
        let complete = ResolvableProfile {
            body: crate::profile::ProfileBody::Complete(crate::GameProfile::offline("Steve")),
            skin: crate::SkinPatch {
                slim: Some(true),
                ..crate::SkinPatch::default()
            },
        };
        assert_eq!(
            ResolvableProfile::from_nbt_value(&complete.to_nbt_value()),
            Some(complete)
        );
        assert_eq!(
            ResolvableProfile::from_nbt_value(&NbtValue::String("Alex".into())),
            Some(ResolvableProfile::named("Alex"))
        );
    }
}
