//! `potion_contents` and suspicious stew effects, and the status effect instances they (and
//! consume effects) carry.

use crate::codec::{Codec, Error, MapReader, MapWriter, Result, UnsignedByte, check_int};
use crate::ops::Ops;
use crate::registry::{MobEffects, Potions, Ref};
use crate::wire::{Int, List, Opt, Reader, Same, Str, VarInt, Wire, WireAs, Writer};
use crate::wire_record;

// =============================================================================================
// Status effect instances
// =============================================================================================

/// The settings of a status effect instance (vanilla `MobEffectInstance.Details`), with an
/// optional hidden effect of the same type that takes over when this one ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectDetails {
    /// Amplifier (0..=255).
    pub amplifier: i32,
    /// Duration in ticks (-1 is infinite).
    pub duration: i32,
    /// Ambient (beacon) effect.
    pub ambient: bool,
    /// Particles are shown.
    pub show_particles: bool,
    /// The HUD icon is shown.
    pub show_icon: bool,
    /// The effect underneath this one.
    pub hidden_effect: Option<Box<EffectDetails>>,
}

impl Default for EffectDetails {
    fn default() -> Self {
        Self {
            amplifier: 0,
            duration: 0,
            ambient: false,
            show_particles: true,
            show_icon: true,
            hidden_effect: None,
        }
    }
}

impl EffectDetails {
    fn encode_fields<O: Ops>(&self, w: &mut MapWriter<'_, O>) -> Result<()> {
        check_int(self.amplifier, 0, 255).map_err(|e| e.at("amplifier"))?;
        // An unsigned byte: a byte on disk and in hashes.
        w.def("amplifier", &UnsignedByte(self.amplifier), &UnsignedByte(0))?;
        w.def("duration", &self.duration, &0)?;
        w.def("ambient", &self.ambient, &false)?;
        w.def("show_particles", &self.show_particles, &true)?;
        // `show_icon` is read as optional but always written.
        w.req("show_icon", &self.show_icon)?;
        if let Some(hidden) = &self.hidden_effect {
            w.req("hidden_effect", &**hidden)?;
        }
        Ok(())
    }

    fn decode_fields<O: Ops>(r: &MapReader<'_, '_, O>) -> Result<Self> {
        // Any number's low byte, read as unsigned (always 0..=255).
        let amplifier = r.def("amplifier", UnsignedByte(0))?.0;
        let show_particles = r.def("show_particles", true)?;
        Ok(Self {
            amplifier,
            duration: r.def("duration", 0)?,
            ambient: r.def("ambient", false)?,
            show_particles,
            show_icon: r.def("show_icon", show_particles)?,
            hidden_effect: r.opt::<Self>("hidden_effect")?.map(Box::new),
        })
    }
}

impl Codec for EffectDetails {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        self.encode_fields(&mut w)?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        Self::decode_fields(&MapReader::new(ops, value)?)
    }
}

impl Wire for EffectDetails {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.var_int(self.amplifier);
        w.var_int(self.duration);
        w.bool(self.ambient);
        w.bool(self.show_particles);
        w.bool(self.show_icon);
        <Opt<Same> as WireAs<Option<Box<Self>>>>::write(&self.hidden_effect, w)
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        r.nested(|r| {
            Ok(Self {
                // The instance constructor clamps the amplifier.
                amplifier: r.var_int()?.clamp(0, 255),
                duration: r.var_int()?,
                ambient: r.bool()?,
                show_particles: r.bool()?,
                show_icon: r.bool()?,
                hidden_effect: <Opt<Same> as WireAs<Option<Box<Self>>>>::read(r)?,
            })
        })
    }
}

impl Wire for Box<EffectDetails> {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        (**self).write(w)
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        EffectDetails::read(r).map(Box::new)
    }
}

/// A status effect instance (vanilla `MobEffectInstance`): `{id, ...details}` on disk.
///
/// Equality follows vanilla: the effect and the top-level details, ignoring the hidden effect.
#[derive(Debug, Clone)]
pub struct MobEffectInstance {
    /// The effect.
    pub effect: Ref<MobEffects>,
    /// Amplifier, duration, flags and hidden effect.
    pub details: EffectDetails,
}

impl PartialEq for MobEffectInstance {
    fn eq(&self, other: &Self) -> bool {
        let (a, b) = (&self.details, &other.details);
        self.effect == other.effect
            && a.duration == b.duration
            && a.amplifier == b.amplifier
            && a.ambient == b.ambient
            && a.show_particles == b.show_particles
            && a.show_icon == b.show_icon
    }
}

impl Codec for MobEffectInstance {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        w.req("id", &self.effect)?;
        self.details.encode_fields(&mut w)?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        Ok(Self {
            effect: r.req("id")?,
            details: EffectDetails::decode_fields(&r)?,
        })
    }
}

wire_record!(MobEffectInstance {
    effect: Same,
    details: Same
});

// =============================================================================================
// Potion contents
// =============================================================================================

/// `potion_contents`: a base potion, a custom color, custom effects and a custom name.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PotionContents {
    /// The base potion.
    pub potion: Option<Ref<Potions>>,
    /// An ARGB color overriding the effects' colors.
    pub custom_color: Option<i32>,
    /// Effects added to the potion's.
    pub custom_effects: Vec<MobEffectInstance>,
    /// Name suffix used for the item name.
    pub custom_name: Option<String>,
}

/// `PotionContents.CODEC`: the full record, or a bare potion id; always written as the record.
impl Codec for PotionContents {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        w.opt("potion", &self.potion)?;
        w.opt("custom_color", &self.custom_color)?;
        w.def("custom_effects", &self.custom_effects, &Vec::new())?;
        w.opt("custom_name", &self.custom_name)?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        if ops.get_string(value).is_some() {
            return Ok(Self {
                potion: Some(Ref::decode(ops, value)?),
                ..Self::default()
            });
        }
        let r = MapReader::new(ops, value)
            .map_err(|_| Error::invalid("expected a potion id or potion contents"))?;
        Ok(Self {
            potion: r.opt("potion")?,
            custom_color: r.opt("custom_color")?,
            custom_effects: r.def("custom_effects", Vec::new())?,
            custom_name: r.opt("custom_name")?,
        })
    }
}

wire_record!(PotionContents {
    potion: Opt<Same>,
    custom_color: Opt<Int>,
    custom_effects: List<Same>,
    custom_name: Opt<Str>,
});

// =============================================================================================
// Suspicious stew
// =============================================================================================

/// One effect of `suspicious_stew_effects`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StewEffect {
    /// The effect.
    pub effect: Ref<MobEffects>,
    /// Duration in ticks (default 160; an invalid value reads as the default).
    pub duration: i32,
}

impl Codec for StewEffect {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        w.req("id", &self.effect)?;
        w.def("duration", &self.duration, &160)?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        Ok(Self {
            effect: r.req("id")?,
            duration: r.lenient("duration").unwrap_or(160),
        })
    }
}

wire_record!(StewEffect {
    effect: Same,
    duration: VarInt
});

/// `suspicious_stew_effects`: a plain list.
pub type SuspiciousStewEffects = Vec<StewEffect>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::deep::tests::round_trip;
    use crate::ops::JsonOps;
    use serde_json::json;

    #[test]
    fn effects_write_show_icon_and_compare_without_hidden() {
        let effect = round_trip::<MobEffectInstance>(
            &json!({"id": "minecraft:regeneration", "amplifier": 1, "duration": 100, "show_icon": true}),
        );
        assert_eq!(effect.details.amplifier, 1);
        // `show_icon` defaults to `show_particles` and is always written.
        let hidden = MobEffectInstance::decode(
            &JsonOps,
            &json!({"id": "minecraft:speed", "show_particles": false}),
        )
        .unwrap();
        assert!(!hidden.details.show_icon);
        assert_eq!(
            hidden.encode(&JsonOps).ok(),
            Some(json!({"id": "minecraft:speed", "show_particles": false, "show_icon": false}))
        );
        let nested = round_trip::<MobEffectInstance>(&json!({
            "id": "minecraft:speed", "duration": 10, "show_icon": true,
            "hidden_effect": {"duration": 200, "show_icon": true}
        }));
        let mut other = nested.clone();
        other.details.hidden_effect = None;
        assert_eq!(nested, other);
        // The amplifier is an unsigned byte: the low byte of any number, a byte on disk.
        let wrapped = MobEffectInstance::decode(
            &JsonOps,
            &json!({"id": "minecraft:speed", "amplifier": 256 + 200}),
        )
        .unwrap();
        assert_eq!(wrapped.details.amplifier, 200);
        let nbt = wrapped.encode(&crate::ops::NbtOps).unwrap();
        let plank_nbt::Tag::Compound(nbt) = nbt else {
            panic!("not a compound: {nbt:?}");
        };
        assert_eq!(nbt.get("amplifier"), Some(&plank_nbt::Tag::Byte(-56)));
        let mut too_large = wrapped.clone();
        too_large.details.amplifier = 256;
        assert!(too_large.encode(&JsonOps).is_err());
    }

    #[test]
    fn potion_contents_accept_a_bare_potion() {
        round_trip::<PotionContents>(&json!({}));
        round_trip::<PotionContents>(&json!({
            "potion": "minecraft:swiftness", "custom_color": 255,
            "custom_effects": [{"id": "minecraft:speed", "show_icon": true}], "custom_name": "x"
        }));
        let bare = PotionContents::decode(&JsonOps, &json!("minecraft:water")).unwrap();
        assert_eq!(
            bare.encode(&JsonOps).ok(),
            Some(json!({"potion": "minecraft:water"}))
        );
        round_trip::<StewEffect>(&json!({"id": "minecraft:night_vision"}));
        let lenient =
            StewEffect::decode(&JsonOps, &json!({"id": "minecraft:speed", "duration": "x"}));
        assert_eq!(lenient.map(|e| e.duration).ok(), Some(160));
    }
}
