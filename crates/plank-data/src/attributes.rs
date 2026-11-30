//! Attribute definitions from Plank's data probe (ADR 0013, M10 D44): every entry of the
//! `minecraft:attribute` registry with its default, range, whether clients are sent its value
//! (`update_attributes`) and its sentiment (how tooltips colour a change).
//!
//! The values a given entity type starts with (its default attribute supplier) are in
//! [`crate::entities::EntityType::attributes`].

/// How a change of the attribute reads to the player (`Attribute.Sentiment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sentiment {
    /// An increase is good.
    Positive,
    /// Neither.
    Neutral,
    /// An increase is bad.
    Negative,
}

/// How an attribute modifier applies (`AttributeModifier.Operation`, in network id order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// Added to the base value.
    AddValue = 0,
    /// The base value times the amount, added after every `AddValue`.
    AddMultipliedBase = 1,
    /// Multiplies the running total by `1 + amount`, last.
    AddMultipliedTotal = 2,
}

/// One attribute (`RangedAttribute`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Attribute {
    /// Registry name, e.g. `minecraft:max_health`.
    pub name: &'static str,
    /// The base value of an instance created without a supplier value.
    pub default: f64,
    /// The smallest value (values are clamped).
    pub min: f64,
    /// The largest value.
    pub max: f64,
    /// Whether clients are sent the value (`isClientSyncable`).
    pub syncable: bool,
    /// The sentiment.
    pub sentiment: Sentiment,
    /// The translation key of its name.
    pub translation_key: &'static str,
}

impl Attribute {
    /// The value clamped into the attribute's range (`sanitizeValue`; NaN becomes the minimum).
    pub fn sanitize(&self, value: f64) -> f64 {
        if value.is_nan() {
            self.min
        } else {
            value.clamp(self.min, self.max)
        }
    }
}

#[rustfmt::skip]
#[allow(clippy::unreadable_literal, clippy::excessive_precision)]
#[path = "generated/attributes.rs"]
mod generated;

pub use generated::ATTRIBUTES;

/// The attribute with registry id `id`.
pub fn attribute(id: u16) -> Option<&'static Attribute> {
    ATTRIBUTES.get(usize::from(id))
}

/// The registry id of the attribute named `name` (e.g. `minecraft:armor`).
pub fn attribute_id(name: &str) -> Option<u16> {
    // A hint per name address (the rules ask with the same constants every tick), checked
    // against the name, so any string is safe; a miss searches and refills the slot.
    thread_local! {
        static HINTS: [std::cell::Cell<(usize, u16)>; 16] =
            const { [const { std::cell::Cell::new((0, 0)) }; 16] };
    }
    let address = name.as_ptr() as usize;
    let slot = (address >> 3) & 15;
    let (hinted, id) = HINTS.with(|hints| hints[slot].get());
    if hinted == address
        && ATTRIBUTES
            .get(usize::from(id))
            .is_some_and(|a| a.name == name)
    {
        return Some(id);
    }
    let id = ATTRIBUTES
        .iter()
        .position(|a| a.name == name)
        .and_then(|i| u16::try_from(i).ok())?;
    HINTS.with(|hints| hints[slot].set((address, id)));
    Some(id)
}

/// The attribute named `name`.
pub fn attribute_named(name: &str) -> Option<&'static Attribute> {
    attribute(attribute_id(name)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::static_registry;

    #[test]
    fn table_follows_the_registry() {
        let registry = static_registry("minecraft:attribute").unwrap();
        assert_eq!(ATTRIBUTES.len(), registry.len());
        for (id, a) in ATTRIBUTES.iter().enumerate() {
            assert_eq!(Some(a.name), registry.entry(u32::try_from(id).unwrap()));
            assert!(a.min <= a.default && a.default <= a.max, "{}", a.name);
        }
    }

    #[test]
    fn attribute_spot_values() {
        let max_health = attribute_named("minecraft:max_health").unwrap();
        assert_eq!(
            (max_health.default, max_health.min, max_health.max),
            (20.0, 1.0, 1024.0)
        );
        assert!(max_health.syncable);
        let attack_speed = attribute_named("minecraft:attack_speed").unwrap();
        assert_eq!(attack_speed.default, 4.0);
        assert!(attack_speed.syncable);
        let attack_damage = attribute_named("minecraft:attack_damage").unwrap();
        assert!(!attack_damage.syncable);
        assert_eq!(attack_damage.default, 2.0);
        let armor = attribute_named("minecraft:armor").unwrap();
        assert_eq!((armor.default, armor.min, armor.max), (0.0, 0.0, 30.0));
        assert_eq!(
            attribute_named("minecraft:burning_time").unwrap().sentiment,
            Sentiment::Negative
        );
        assert_eq!(
            attribute_named("minecraft:gravity").unwrap().sentiment,
            Sentiment::Neutral
        );
        assert_eq!(armor.sanitize(45.0), 30.0);
        assert_eq!(max_health.sanitize(f64::NAN), 1.0);
    }
}
