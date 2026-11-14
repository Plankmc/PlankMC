//! Chat/text components: the rich text model used for chat, MOTDs, disconnect reasons, etc.
//!
//! This module only models components and their JSON form. The NBT form used in-game is
//! produced by `plank-protocol`, which owns wire formats.

use serde_json::{Map, Value};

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
        args: Vec<TextComponent>,
        /// Text shown when the client does not know the key.
        fallback: Option<String>,
    },
}

impl Default for Content {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

/// Formatting of a [`TextComponent`]. `None` means "inherit from the parent".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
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
}

impl Style {
    /// Whether no formatting is set at all.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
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
}

impl TextColor {
    /// The serialized form: a color name or `#RRGGBB`.
    pub fn serialized(self) -> String {
        match self {
            Self::Named(named) => named.name().to_owned(),
            Self::Rgb(rgb) => format!("#{:06X}", rgb & 0x00FF_FFFF),
        }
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

    /// A translatable component with arguments.
    pub fn translatable(key: impl Into<String>, args: Vec<TextComponent>) -> Self {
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
                        Value::Array(args.iter().map(Self::to_json).collect()),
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
    fn rgb_color_is_hex() {
        assert_eq!(TextColor::Rgb(0x00ff_8800).serialized(), "#FF8800");
    }
}
