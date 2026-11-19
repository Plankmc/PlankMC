//! Recipe ingredients (vanilla `Ingredient`): a set of items, either a named item tag or a
//! list of items. Matching is by item only; components are ignored.

use plank_data::tags::{Tag, registry_tag};
use plank_items::ItemId;
use serde_json::Value;

/// The items an ingredient accepts.
#[derive(Debug, Clone)]
pub enum Ingredient {
    /// A named item tag (`#minecraft:planks`): stays a tag on the wire.
    Tag(&'static Tag),
    /// Items listed by id, in order (a single id is a list of one).
    Items(Vec<ItemId>),
}

impl PartialEq for Ingredient {
    /// Vanilla compares the holder sets: a tag equals the same tag, a list the same list.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Tag(a), Self::Tag(b)) => a.name == b.name,
            (Self::Items(a), Self::Items(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Ingredient {}

impl Ingredient {
    /// Parses `"minecraft:stick"`, `"#minecraft:planks"` or a list of item ids.
    pub fn parse(value: &Value) -> Result<Self, String> {
        match value {
            Value::String(text) => {
                if let Some(tag) = text.strip_prefix('#') {
                    registry_tag("minecraft:item", tag)
                        .map(Self::Tag)
                        .ok_or_else(|| format!("unknown item tag {text}"))
                } else {
                    item(text).map(|item| Self::Items(vec![item]))
                }
            }
            Value::Array(items) => {
                let items = items
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .ok_or_else(|| format!("invalid item {v}"))
                            .and_then(item)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if items.is_empty() {
                    return Err("empty ingredient".into());
                }
                Ok(Self::Items(items))
            }
            _ => Err(format!("invalid ingredient {value}")),
        }
    }

    /// A single item.
    pub fn of(item: ItemId) -> Self {
        Self::Items(vec![item])
    }

    /// `test`: whether the item is in the set.
    pub fn test(&self, item: ItemId) -> bool {
        if item.is_air() {
            return false;
        }
        match self {
            Self::Tag(tag) => tag.contains(u32::from(item.raw())),
            Self::Items(items) => items.contains(&item),
        }
    }

    /// The items, in holder set order.
    pub fn items(&self) -> Vec<ItemId> {
        match self {
            Self::Tag(tag) => tag
                .ids
                .iter()
                .filter_map(|&id| ItemId::from_raw(id))
                .collect(),
            Self::Items(items) => items.clone(),
        }
    }

    /// Whether the set is empty (an empty tag makes a recipe impossible to place).
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Tag(tag) => tag.ids.is_empty(),
            Self::Items(items) => items.is_empty(),
        }
    }

    /// The tag name, for a tag ingredient.
    pub fn tag_name(&self) -> Option<&'static str> {
        match self {
            Self::Tag(tag) => Some(tag.name),
            Self::Items(_) => None,
        }
    }
}

/// An item by id (never air).
pub(crate) fn item(name: &str) -> Result<ItemId, String> {
    ItemId::from_name(name)
        .filter(|item| !item.is_air())
        .ok_or_else(|| format!("unknown item {name}"))
}
