//! Goat horn instruments: the facts of a stack's `instrument` component, from the component
//! itself or from the instrument registry data.
//!
//! Vanilla's `Instrument` record holds the sound, the use duration (seconds), the audible
//! range and the durability damage. The item component is a holder: a registry reference
//! (`minecraft:ponder_goat_horn`) or an inline value (a data pack's instrument). The registry
//! entries live in `plank-data`'s registry data, read here as JSON.

use plank_items::components::records::{InstrumentDirect, SoundHolder};
use plank_items::registry::Holder;
use plank_items::{ComponentType, ComponentValue, ItemStack};

/// The facts of one instrument (vanilla `Instrument`).
#[derive(Debug, Clone, PartialEq)]
pub struct Instrument {
    /// The sound played.
    pub sound: SoundHolder,
    /// Use duration in seconds.
    pub use_duration: f32,
    /// Audible range.
    pub range: f32,
    /// Durability lost per use.
    pub durability_damage: i32,
}

/// The instrument of `stack`, `None` without an `instrument` component.
pub fn of(stack: &ItemStack) -> Option<Instrument> {
    let Some(ComponentValue::Instrument(holder)) = stack.get(ComponentType::INSTRUMENT) else {
        return None;
    };
    match &**holder {
        Holder::Reference(reference) => from_registry(reference.name()),
        Holder::Direct(direct) => Some(from_direct(direct)),
    }
}

/// The facts of an inline instrument.
fn from_direct(direct: &InstrumentDirect) -> Instrument {
    Instrument {
        sound: direct.sound_event.clone(),
        use_duration: direct.use_duration,
        range: direct.range,
        durability_damage: direct.durability_damage,
    }
}

/// The facts of the registry instrument `name`, read from the registry data of the running
/// game version.
fn from_registry(name: &str) -> Option<Instrument> {
    let entries = plank_data::registry::registry_data("minecraft:instrument")?;
    let json = entries
        .iter()
        .find(|(id, _)| *id == name)
        .map(|(_, json)| *json)?;
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let sound = value.get("sound_event")?.as_str()?;
    let sound = plank_items::registry::Ref::from_name(sound)?;
    Some(Instrument {
        sound: Holder::Reference(sound),
        #[allow(
            clippy::cast_possible_truncation,
            reason = "the data's seconds are a small float"
        )]
        use_duration: value.get("use_duration")?.as_f64()? as f32,
        #[allow(
            clippy::cast_possible_truncation,
            reason = "the data's range is a small float"
        )]
        range: value.get("range")?.as_f64()? as f32,
        #[allow(
            clippy::cast_possible_truncation,
            reason = "the data's damage is a small integer"
        )]
        durability_damage: value
            .get("durability_damage")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32,
    })
}

/// The `minecraft:sound_event` id of a sound holder (a reference, or an inline sound by its
/// resource name).
pub fn sound_id(holder: &SoundHolder) -> Option<u32> {
    match holder {
        Holder::Reference(sound) => Some(sound.id()),
        Holder::Direct(direct) => {
            crate::interaction::consume::named_sound(&direct.sound_id.to_string())
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod tests {
    use plank_items::ItemId;

    use super::*;

    #[test]
    fn goat_horns_read_their_registry_instrument() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let horn = ItemStack::of(ItemId::from_name("minecraft:goat_horn").unwrap(), 1);
        let instrument = of(&horn).expect("the default goat horn has an instrument");
        assert_eq!(instrument.use_duration, 7.0);
        assert_eq!(instrument.range, 256.0);
        assert_eq!(instrument.durability_damage, 0);
        assert!(sound_id(&instrument.sound).is_some());
        // A stack without the component has none.
        let stone = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 1);
        assert_eq!(of(&stone), None);
    }
}
