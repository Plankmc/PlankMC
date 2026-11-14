//! Wire forms of text components.
//!
//! * In configuration and play, components are network NBT ([`TextComponent`]'s own `Encode`).
//! * In status and login, components are JSON strings ([`JsonText`]).
//!
//! Like vanilla, plain literal text with no style and no children collapses to a bare string
//! (an NBT string tag or a JSON string).

use plank_nbt::{Compound, Tag};
use plank_types::text::{Content, TextComponent};

use crate::types::{BoundedString, Nbt};
use crate::{Decode, DecodeError, Encode, EncodeError};

/// Maximum JSON length of a login disconnect reason.
const MAX_JSON_TEXT: usize = 262_144;

/// Converts a component to its NBT form.
pub fn to_nbt(component: &TextComponent) -> Tag {
    if let (true, Content::Text(text)) = (component.is_plain_text(), &component.content) {
        return Tag::String(text.clone());
    }
    Tag::Compound(to_compound(component))
}

/// The compound form. Children are always written as compounds so that NBT lists stay
/// homogeneous.
fn to_compound(component: &TextComponent) -> Compound {
    let mut map = Compound::new();
    match &component.content {
        Content::Text(text) => {
            map.insert("text", text.as_str());
        }
        Content::Translatable {
            key,
            args,
            fallback,
        } => {
            map.insert("translate", key.as_str());
            if let Some(fallback) = fallback {
                map.insert("fallback", fallback.as_str());
            }
            if !args.is_empty() {
                map.insert(
                    "with",
                    Tag::List(args.iter().map(|a| Tag::Compound(to_compound(a))).collect()),
                );
            }
        }
    }
    if let Some(color) = component.style.color {
        map.insert("color", color.serialized());
    }
    for (name, value) in component.style.flags() {
        if let Some(value) = value {
            map.insert(name, value);
        }
    }
    if !component.extra.is_empty() {
        map.insert(
            "extra",
            Tag::List(
                component
                    .extra
                    .iter()
                    .map(|c| Tag::Compound(to_compound(c)))
                    .collect(),
            ),
        );
    }
    map
}

impl Encode for TextComponent {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        Nbt(Some(to_nbt(self))).encode(out)
    }
}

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
    use plank_types::text::{NamedColor, TextColor};

    #[test]
    fn plain_text_is_an_nbt_string() {
        let mut out = Vec::new();
        TextComponent::text("hi").encode(&mut out).unwrap();
        assert_eq!(out, [8, 0, 2, b'h', b'i']);
    }

    #[test]
    fn styled_text_is_a_compound() {
        let tag = to_nbt(&TextComponent::text("x").color(TextColor::Named(NamedColor::Red)));
        let compound = tag.as_compound().unwrap();
        assert_eq!(compound.get("text").and_then(Tag::as_str), Some("x"));
        assert_eq!(compound.get("color").and_then(Tag::as_str), Some("red"));
    }
}
