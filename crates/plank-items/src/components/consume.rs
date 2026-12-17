//! Consumables and consume effects (`consumable`, `food`, `use_remainder`,
//! `death_protection`).
//!
//! `use_remainder` is a bare [`ItemStackTemplate`](crate::ItemStackTemplate) (vanilla
//! `UseRemainder` wraps one), so it has no type of its own here.

use crate::codec::{Codec, Error, MapReader, MapWriter, Result, check_float, check_int};
use crate::components::deep::{named_enum, sound};
use crate::components::potion::MobEffectInstance;
use crate::components::records::SoundHolder;
use crate::components::scalar::OutOfRange;
use crate::ops::Ops;
use crate::record;
use crate::registry::{HolderSet, MobEffects, Ref, RegistryKind};
use crate::wire::{Bool, Float, List, Reader, Same, VarInt, Wire, WireAs, Writer};
use crate::wire_record;

fn check_food(v: &FoodProperties) -> Result<()> {
    check_int(v.nutrition, 0, i32::MAX).map_err(|e| e.at("nutrition"))
}

record! {
    /// `food`: hunger and saturation restored when eaten.
    pub struct FoodProperties {
        /// Hunger points (non-negative).
        pub nutrition: i32 => req "nutrition",
        /// Saturation.
        pub saturation: f32 => req "saturation",
        /// Edible with a full hunger bar.
        pub can_always_eat: bool => def "can_always_eat" = false,
    }
    check = check_food;
}
wire_record!(FoodProperties {
    nutrition: VarInt,
    saturation: Float,
    can_always_eat: Bool,
});

named_enum! {
    /// The animation played while using an item (vanilla `ItemUseAnimation`).
    pub enum ItemUseAnimation (OutOfRange::Zero) {
        None = 0, "none";
        Eat = 1, "eat";
        Drink = 2, "drink";
        Block = 3, "block";
        Bow = 4, "bow";
        Trident = 5, "trident";
        Crossbow = 6, "crossbow";
        Spyglass = 7, "spyglass";
        TootHorn = 8, "toot_horn";
        Brush = 9, "brush";
        Bundle = 10, "bundle";
        Spear = 11, "spear";
    }
}

/// `minecraft:consume_effect_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConsumeEffectTypes;

impl RegistryKind for ConsumeEffectTypes {
    const NAME: &'static str = "minecraft:consume_effect_type";
}

/// An effect applied when an item is consumed or a totem triggers (vanilla `ConsumeEffect`,
/// dispatched on `type`).
#[derive(Debug, Clone, PartialEq)]
pub enum ConsumeEffect {
    /// `apply_effects`.
    ApplyEffects {
        /// The effects.
        effects: Vec<MobEffectInstance>,
        /// Chance to apply them (0..=1).
        probability: f32,
    },
    /// `remove_effects`.
    RemoveEffects(HolderSet<MobEffects>),
    /// `clear_all_effects`.
    ClearAllEffects,
    /// `teleport_randomly`.
    TeleportRandomly {
        /// Size of the area (positive).
        diameter: f32,
        /// Whether the particles show the direction.
        directional_particles: bool,
    },
    /// `play_sound`.
    PlaySound(SoundHolder),
}

impl ConsumeEffect {
    /// The type name, without namespace.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::ApplyEffects { .. } => "apply_effects",
            Self::RemoveEffects(_) => "remove_effects",
            Self::ClearAllEffects => "clear_all_effects",
            Self::TeleportRandomly { .. } => "teleport_randomly",
            Self::PlaySound(_) => "play_sound",
        }
    }

    fn kind_ref(&self) -> Result<Ref<ConsumeEffectTypes>> {
        Ref::from_name(self.kind())
            .ok_or_else(|| Error::invalid(format!("unknown consume effect {}", self.kind())))
    }

    fn check(&self) -> Result<()> {
        match self {
            Self::ApplyEffects { probability, .. } => {
                check_float(*probability, 0.0, 1.0).map_err(|e| e.at("probability"))
            }
            Self::TeleportRandomly { diameter, .. } => {
                crate::codec::check_positive_float(*diameter).map_err(|e| e.at("diameter"))
            }
            _ => Ok(()),
        }
    }
}

impl Codec for ConsumeEffect {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        self.check()?;
        let mut w = MapWriter::new(ops);
        w.req("type", &self.kind_ref()?)?;
        match self {
            Self::ApplyEffects {
                effects,
                probability,
            } => {
                w.req("effects", effects)?;
                w.def("probability", probability, &1.0)?;
            }
            Self::RemoveEffects(effects) => w.req("effects", effects)?,
            Self::ClearAllEffects => {}
            Self::TeleportRandomly {
                diameter,
                directional_particles,
            } => {
                w.def("diameter", diameter, &16.0)?;
                w.def("directional_particles", directional_particles, &true)?;
            }
            Self::PlaySound(sound) => w.req("sound", sound)?,
        }
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let kind: Ref<ConsumeEffectTypes> = r.req("type")?;
        let effect = match kind.name() {
            "minecraft:apply_effects" => Self::ApplyEffects {
                effects: r.req("effects")?,
                probability: r.def("probability", 1.0)?,
            },
            "minecraft:remove_effects" => Self::RemoveEffects(r.req("effects")?),
            "minecraft:clear_all_effects" => Self::ClearAllEffects,
            "minecraft:teleport_randomly" => Self::TeleportRandomly {
                diameter: r.def("diameter", 16.0)?,
                directional_particles: r.def("directional_particles", true)?,
            },
            "minecraft:play_sound" => Self::PlaySound(r.req("sound")?),
            other => return Err(Error::invalid(format!("unknown consume effect {other}"))),
        };
        effect.check()?;
        Ok(effect)
    }
}

impl Wire for ConsumeEffect {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        self.kind_ref()?.write(w)?;
        match self {
            Self::ApplyEffects {
                effects,
                probability,
            } => {
                <List<Same> as WireAs<_>>::write(effects, w)?;
                w.f32(*probability);
            }
            Self::RemoveEffects(effects) => effects.write(w)?,
            Self::ClearAllEffects => {}
            Self::TeleportRandomly {
                diameter,
                directional_particles,
            } => {
                w.f32(*diameter);
                w.bool(*directional_particles);
            }
            Self::PlaySound(sound) => sound.write(w)?,
        }
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let kind = Ref::<ConsumeEffectTypes>::read(r)?;
        Ok(match kind.name() {
            "minecraft:apply_effects" => Self::ApplyEffects {
                effects: <List<Same> as WireAs<_>>::read(r)?,
                probability: r.f32()?,
            },
            "minecraft:remove_effects" => Self::RemoveEffects(HolderSet::read(r)?),
            "minecraft:clear_all_effects" => Self::ClearAllEffects,
            "minecraft:teleport_randomly" => Self::TeleportRandomly {
                diameter: r.f32()?,
                directional_particles: r.bool()?,
            },
            "minecraft:play_sound" => Self::PlaySound(SoundHolder::read(r)?),
            other => return Err(Error::invalid(format!("unknown consume effect {other}"))),
        })
    }
}

fn check_consumable(v: &Consumable) -> Result<()> {
    check_float(v.consume_seconds, 0.0, f32::MAX).map_err(|e| e.at("consume_seconds"))
}

record! {
    /// `consumable`: how the item is consumed and what that does.
    pub struct Consumable {
        /// Seconds to consume (non-negative).
        pub consume_seconds: f32 => def "consume_seconds" = 1.6,
        /// The use animation.
        pub animation: ItemUseAnimation => def "animation" = ItemUseAnimation::Eat,
        /// The sound played while consuming.
        pub sound: Option<SoundHolder> => vdef "sound" = sound("entity.generic.eat"),
        /// Whether item particles are shown.
        pub has_consume_particles: bool => def "has_consume_particles" = true,
        /// Effects applied when consumed.
        pub on_consume_effects: Vec<ConsumeEffect> => def "on_consume_effects" = Vec::new(),
    }
    check = check_consumable;
}
/// The consume sound: optional on 26.4's wire, a bare holder on 26.3's.
struct ConsumeSound;

impl WireAs<Option<SoundHolder>> for ConsumeSound {
    fn write(value: &Option<SoundHolder>, w: &mut Writer<'_>) -> Result<()> {
        super::write_optional_sound(value.as_ref(), &sound("entity.generic.eat"), w)
    }

    fn read(r: &mut Reader<'_>) -> Result<Option<SoundHolder>> {
        super::read_optional_sound(r)
    }
}

wire_record!(Consumable {
    consume_seconds: Float,
    animation: Same,
    sound: ConsumeSound,
    has_consume_particles: Bool,
    on_consume_effects: List<Same>,
});

record! {
    /// `death_protection`: the item saves its holder from death (a totem).
    pub struct DeathProtection {
        /// Effects applied when it triggers.
        pub death_effects: Vec<ConsumeEffect> => def "death_effects" = Vec::new(),
    }
}
wire_record!(DeathProtection { death_effects: List<Same> });

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::deep::tests::round_trip;
    use crate::ops::JsonOps;
    use serde_json::json;

    #[test]
    fn consumables_round_trip() {
        round_trip::<FoodProperties>(&json!({"nutrition": 4, "saturation": 2.4}));
        round_trip::<Consumable>(&json!({}));
        round_trip::<Consumable>(&json!({
            "animation": "drink", "consume_seconds": 0.8, "has_consume_particles": false,
            "sound": "minecraft:entity.generic.drink",
            "on_consume_effects": [
                {"type": "minecraft:apply_effects", "probability": 0.3,
                 "effects": [{"id": "minecraft:hunger", "duration": 600, "show_icon": true}]},
                {"type": "minecraft:remove_effects", "effects": "#minecraft:x"},
                {"type": "minecraft:clear_all_effects"},
                {"type": "minecraft:teleport_randomly", "diameter": 8.0},
                {"type": "minecraft:play_sound", "sound": "minecraft:entity.player.burp"}
            ]
        }));
        round_trip::<DeathProtection>(
            &json!({"death_effects": [{"type": "minecraft:clear_all_effects"}]}),
        );
        assert!(
            FoodProperties::decode(&JsonOps, &json!({"nutrition": -1, "saturation": 0})).is_err()
        );
        assert!(ConsumeEffect::decode(&JsonOps, &json!({"type": "minecraft:nope"})).is_err());
        assert!(
            ConsumeEffect::decode(
                &JsonOps,
                &json!({"type": "minecraft:apply_effects", "effects": [], "probability": 2.0})
            )
            .is_err()
        );
    }

    fn sample_consumable() -> Consumable {
        Consumable {
            consume_seconds: 0.0,
            animation: ItemUseAnimation::Eat,
            sound: Some(sound("entity.generic.eat")),
            has_consume_particles: false,
            on_consume_effects: Vec::new(),
        }
    }

    #[test]
    fn consume_sound_is_optional_in_26_4() {
        use crate::wire::{Opt, Reader, Wire, WireAs, Writer};

        let value = sample_consumable();
        let mut animation = Vec::new();
        Same::write(&value.animation, &mut Writer::new(&mut animation)).unwrap();
        let mut eaten = Vec::new();
        Opt::<Same>::write(&value.sound, &mut Writer::new(&mut eaten)).unwrap();
        // seconds, animation, optional sound (presence then holder), particles, effect count.
        let mut expected = vec![0, 0, 0, 0];
        expected.extend(&animation);
        expected.extend(&eaten);
        expected.extend([0, 0]);

        let mut reader = Reader::new(&expected);
        let read = Consumable::read(&mut reader).unwrap();
        assert!(reader.is_empty(), "{read:?} leaves bytes over");
        assert_eq!(read, value);
        let mut out = Vec::new();
        read.write(&mut Writer::new(&mut out)).unwrap();
        assert_eq!(out, expected);

        // Absent stays absent: a false presence byte, not a default sound.
        let absent = Consumable {
            sound: None,
            ..sample_consumable()
        };
        let mut out = Vec::new();
        assert!(absent.sound.is_none(), "the field is empty");
        absent.write(&mut Writer::new(&mut out)).unwrap();
        let mut expected = vec![0, 0, 0, 0];
        expected.extend(&animation);
        expected.extend([0, 0, 0]); // presence false, particles, effect count
        assert_eq!(out, expected, "absent stays absent");
        let mut reader = Reader::new(&out);
        assert_eq!(Consumable::read(&mut reader).unwrap(), absent);
    }

    #[test]
    fn consume_sound_is_bare_in_26_3() {
        use plank_data::GameVersion;

        use crate::registry::IdTranslation;
        use crate::wire::{Reader, Wire, WireAs, Writer};

        let value = sample_consumable();
        let translation = IdTranslation::new(GameVersion::V26_4, GameVersion::V26_3);
        let mut animation = Vec::new();
        Same::write(&value.animation, &mut Writer::new(&mut animation)).unwrap();
        let mut eaten = Vec::new();
        Same::write(
            value.sound.as_ref().unwrap(),
            &mut Writer::with_translation(&mut eaten, translation),
        )
        .unwrap();
        // 26.3: the sound is a bare holder.
        let mut expected = vec![0, 0, 0, 0];
        expected.extend(&animation);
        expected.extend(&eaten);
        expected.extend([0, 0]);

        let canonical = IdTranslation::new(GameVersion::V26_3, GameVersion::V26_4);
        let mut reader = Reader::with_translation(&expected, canonical);
        let read = Consumable::read(&mut reader).unwrap();
        assert!(reader.is_empty(), "{read:?} leaves bytes over");
        assert_eq!(read, value);
        let mut out = Vec::new();
        read.write(&mut Writer::with_translation(&mut out, translation))
            .unwrap();
        assert_eq!(out, expected, "26.3 bytes must not change");
    }

    #[test]
    fn consume_data_defaults_follow_the_version() {
        use plank_data::GameVersion;

        let absent = json!({});
        let present = json!({"sound": "minecraft:entity.generic.eat"});
        plank_data::game_data::with_version(GameVersion::V26_3, || {
            let value = Consumable::decode(&JsonOps, &absent).unwrap();
            assert!(value.sound.is_some(), "26.3 fills the default");
            let value = Consumable::decode(&JsonOps, &present).unwrap();
            assert!(value.sound.is_some());
        });
        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let value = Consumable::decode(&JsonOps, &absent).unwrap();
            assert_eq!(value.sound, None, "26.4 leaves it empty");
            let value = Consumable::decode(&JsonOps, &present).unwrap();
            assert!(value.sound.is_some());
        });
    }
}
