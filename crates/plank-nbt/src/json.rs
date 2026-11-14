//! Conversion from JSON (as produced by the vanilla data generator) to NBT.
//!
//! Vanilla decodes registry data with codecs through `NbtOps`, which accept any numeric tag
//! for any numeric field, so the mapping only has to preserve values, not exact numeric types:
//!
//! * objects → compounds, strings → strings, booleans → bytes (0/1);
//! * integers → `Int` (or `Long` when they do not fit), other numbers → `Double`;
//! * arrays → lists; numeric arrays mixing integers and decimals become all `Double`;
//!   other mixed arrays are encoded as vanilla's heterogeneous lists;
//! * `null` values are dropped.

use serde_json::Value;

use crate::{Compound, Tag};

/// Converts a JSON value to NBT. Returns `None` for `null`.
pub fn from_json(value: &Value) -> Option<Tag> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(b) => Tag::from(*b),
        Value::Number(n) => number(n),
        Value::String(s) => Tag::String(s.clone()),
        Value::Array(items) => {
            let mut tags: Vec<Tag> = items.iter().filter_map(from_json).collect();
            let all_numeric = tags
                .iter()
                .all(|t| matches!(t, Tag::Int(_) | Tag::Long(_) | Tag::Double(_)));
            let any_double = tags.iter().any(|t| matches!(t, Tag::Double(_)));
            if all_numeric && any_double {
                tags = items
                    .iter()
                    .filter_map(Value::as_f64)
                    .map(Tag::Double)
                    .collect();
            }
            Tag::List(tags)
        }
        Value::Object(map) => Tag::Compound(
            map.iter()
                .filter_map(|(k, v)| from_json(v).map(|t| (k.clone(), t)))
                .collect::<Compound>(),
        ),
    })
}

fn number(n: &serde_json::Number) -> Tag {
    if let Some(i) = n.as_i64() {
        return i32::try_from(i).map_or(Tag::Long(i), Tag::Int);
    }
    if let Some(u) = n.as_u64() {
        // Above i64::MAX: keep the bit pattern, as Java's long would.
        return Tag::Long(i64::from_ne_bytes(u.to_ne_bytes()));
    }
    Tag::Double(n.as_f64().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_types_like_vanilla_codecs_expect() {
        let tag = from_json(&json!({
            "has_precipitation": true,
            "temperature": 0.8,
            "count": 3,
            "big": 4_000_000_000_i64,
            "name": "minecraft:plains",
            "mixed_numbers": [1, 2.5],
            "mixed": ["a", {"b": 1}],
            "nothing": null
        }))
        .unwrap();
        let c = tag.as_compound().unwrap();
        assert_eq!(c.get("has_precipitation"), Some(&Tag::Byte(1)));
        assert_eq!(c.get("temperature"), Some(&Tag::Double(0.8)));
        assert_eq!(c.get("count"), Some(&Tag::Int(3)));
        assert_eq!(c.get("big"), Some(&Tag::Long(4_000_000_000)));
        assert_eq!(
            c.get("mixed_numbers"),
            Some(&Tag::List(vec![Tag::Double(1.0), Tag::Double(2.5)]))
        );
        assert!(c.get("nothing").is_none());
        // Mixed lists survive an encode/decode round trip (wrapped on the wire).
        let bytes = crate::to_network_bytes(&tag).unwrap();
        assert_eq!(crate::from_network_bytes(&bytes).unwrap().0, Some(tag));
    }
}
