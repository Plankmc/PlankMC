//! Mob effects and potions from Plank's data probe (ADR 0013, M10 D44).
//!
//! Per mob effect ([`MobEffect`], indexed by `minecraft:mob_effect` registry id): category,
//! colour, whether it is instantaneous, the client's blend durations, the particle and the sound
//! played when added, and the attribute modifiers it applies at amplifier 0 (vanilla scales each
//! amount by `amplifier + 1`, which the probe checks). Per potion ([`Potion`], indexed by
//! `minecraft:potion` registry id): its base name and effect instances (M10b's potions and
//! tipped arrows; effect colours for the potion contents colour).
//!
//! What an effect does each tick (regeneration, poison, wither, hunger, ...) is behaviour and is
//! implemented by hand.

use crate::attributes::Operation;

/// An effect's category (`MobEffectCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectCategory {
    /// Helps the entity.
    Beneficial,
    /// Harms the entity.
    Harmful,
    /// Neither.
    Neutral,
}

/// One attribute modifier of an effect, at amplifier 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectModifier {
    /// `minecraft:attribute` registry id.
    pub attribute: u16,
    /// The modifier id (`minecraft:effect.speed`).
    pub id: &'static str,
    /// The amount at amplifier 0.
    pub amount: f64,
    /// How it applies.
    pub operation: Operation,
}

impl EffectModifier {
    /// The amount at `amplifier` (`amount × (amplifier + 1)`).
    pub fn amount_at(&self, amplifier: u8) -> f64 {
        self.amount * (f64::from(amplifier) + 1.0)
    }
}

/// One mob effect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MobEffect {
    /// Registry name, e.g. `minecraft:speed`.
    pub name: &'static str,
    /// Category.
    pub category: EffectCategory,
    /// Colour (RGB) of its particles and of potions holding it.
    pub color: u32,
    /// Applied once (instant health and damage, saturation).
    pub instantaneous: bool,
    /// Ticks the client blends the effect in (darkness, nausea).
    pub blend_in: u16,
    /// Ticks the client blends the effect out.
    pub blend_out: u16,
    /// Ticks before the end at which the blend out starts.
    pub blend_out_advance: u16,
    /// The particle type of an instance at amplifier 0 (`minecraft:entity_effect` for most).
    pub particle: &'static str,
    /// The sound event played when the effect is added, if any.
    pub sound_on_added: Option<&'static str>,
    /// Attribute modifiers at amplifier 0, in vanilla's iteration order.
    pub modifiers: &'static [EffectModifier],
}

/// One effect instance of a potion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PotionEffect {
    /// `minecraft:mob_effect` registry id.
    pub effect: u16,
    /// Duration in ticks.
    pub duration: i32,
    /// Amplifier (0 is level I).
    pub amplifier: u8,
    /// Ambient (beacon-like particles).
    pub ambient: bool,
    /// Particles visible.
    pub visible: bool,
    /// Icon shown.
    pub show_icon: bool,
}

/// One potion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Potion {
    /// Registry name, e.g. `minecraft:long_swiftness`.
    pub name: &'static str,
    /// The base name shared by its variants (`swiftness`), used for item names.
    pub base_name: &'static str,
    /// Its effect instances.
    pub effects: &'static [PotionEffect],
}

#[rustfmt::skip]
#[allow(clippy::unreadable_literal, clippy::excessive_precision)]
#[path = "generated/mob_effects.rs"]
mod mob_effects;

#[rustfmt::skip]
#[path = "generated/potions.rs"]
mod potions;

pub use mob_effects::MOB_EFFECTS;
pub use potions::POTIONS;

/// The mob effect with registry id `id`.
pub fn mob_effect(id: u16) -> Option<&'static MobEffect> {
    MOB_EFFECTS.get(usize::from(id))
}

/// The registry id of the mob effect named `name` (e.g. `minecraft:speed`).
pub fn mob_effect_id(name: &str) -> Option<u16> {
    MOB_EFFECTS
        .iter()
        .position(|e| e.name == name)
        .and_then(|i| u16::try_from(i).ok())
}

/// The mob effect named `name`.
pub fn mob_effect_named(name: &str) -> Option<&'static MobEffect> {
    mob_effect(mob_effect_id(name)?)
}

/// The potion with registry id `id`.
pub fn potion(id: u16) -> Option<&'static Potion> {
    POTIONS.get(usize::from(id))
}

/// The potion named `name` (e.g. `minecraft:strong_healing`).
pub fn potion_named(name: &str) -> Option<&'static Potion> {
    POTIONS.iter().find(|p| p.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attributes::{attribute, attribute_id};
    use crate::registry::static_registry;

    #[test]
    fn tables_follow_the_registries() {
        let effects = static_registry("minecraft:mob_effect").unwrap();
        assert_eq!(MOB_EFFECTS.len(), effects.len());
        for (id, e) in MOB_EFFECTS.iter().enumerate() {
            assert_eq!(Some(e.name), effects.entry(u32::try_from(id).unwrap()));
            assert!(e.color <= 0xFF_FFFF);
            for m in e.modifiers {
                assert!(attribute(m.attribute).is_some());
            }
        }
        let potions = static_registry("minecraft:potion").unwrap();
        assert_eq!(POTIONS.len(), potions.len());
        for p in POTIONS {
            for e in p.effects {
                assert!(mob_effect(e.effect).is_some());
            }
        }
    }

    fn only_modifier(effect: &str) -> (&'static str, f64, Operation) {
        let e = mob_effect_named(effect).unwrap();
        assert_eq!(e.modifiers.len(), 1, "{effect}");
        let m = e.modifiers[0];
        (attribute(m.attribute).unwrap().name, m.amount, m.operation)
    }

    #[test]
    fn effect_modifiers() {
        let (attr, amount, op) = only_modifier("minecraft:speed");
        assert_eq!(attr, "minecraft:movement_speed");
        assert!((amount - 0.2).abs() < 1e-7);
        assert_eq!(op, Operation::AddMultipliedTotal);
        assert_eq!(
            only_modifier("minecraft:strength"),
            ("minecraft:attack_damage", 3.0, Operation::AddValue)
        );
        assert_eq!(
            only_modifier("minecraft:health_boost"),
            ("minecraft:max_health", 4.0, Operation::AddValue)
        );
        assert_eq!(
            only_modifier("minecraft:absorption"),
            ("minecraft:max_absorption", 4.0, Operation::AddValue)
        );
        let speed = mob_effect_named("minecraft:speed").unwrap();
        assert_eq!(speed.modifiers[0].id, "minecraft:effect.speed");
        assert!((speed.modifiers[0].amount_at(1) - 0.4).abs() < 1e-7);
        assert_eq!(speed.category, EffectCategory::Beneficial);
        assert!(
            mob_effect_named("minecraft:regeneration")
                .unwrap()
                .modifiers
                .is_empty()
        );
        assert!(
            mob_effect_named("minecraft:instant_health")
                .unwrap()
                .instantaneous
        );
        assert!(!speed.instantaneous);
        assert_eq!(
            mob_effect_named("minecraft:poison").unwrap().category,
            EffectCategory::Harmful
        );
        assert_eq!(speed.particle, "minecraft:entity_effect");
        assert!(attribute_id("minecraft:max_absorption").is_some());
    }

    #[test]
    fn potion_contents() {
        let instant_health = mob_effect_id("minecraft:instant_health").unwrap();
        let healing = potion_named("minecraft:healing").unwrap();
        assert_eq!(healing.base_name, "healing");
        assert_eq!(healing.effects.len(), 1);
        assert_eq!(healing.effects[0].effect, instant_health);
        assert_eq!(healing.effects[0].amplifier, 0);
        let strong = potion_named("minecraft:strong_healing").unwrap();
        assert_eq!(strong.base_name, "healing");
        assert_eq!(strong.effects[0].effect, instant_health);
        assert_eq!(strong.effects[0].amplifier, 1);
        let swiftness = potion_named("minecraft:long_swiftness").unwrap();
        assert_eq!(swiftness.base_name, "swiftness");
        let e = swiftness.effects[0];
        assert_eq!(e.effect, mob_effect_id("minecraft:speed").unwrap());
        assert_eq!((e.duration, e.amplifier), (9600, 0));
        assert!(e.visible && e.show_icon && !e.ambient);
        assert!(potion_named("minecraft:water").unwrap().effects.is_empty());
    }
}
