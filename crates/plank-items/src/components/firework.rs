//! Fireworks and firework explosions.

use crate::codec::{Codec, MapReader, MapWriter, Result, UnsignedByte, check_int, check_list_size};
use crate::components::deep::named_enum;
use crate::components::scalar::OutOfRange;
use crate::ops::Ops;
use crate::record;
use crate::wire::{Bool, Int, List, Same, VarInt};
use crate::wire_record;

named_enum! {
    /// The shape of a firework explosion.
    pub enum FireworkShape (OutOfRange::Zero) {
        SmallBall = 0, "small_ball";
        LargeBall = 1, "large_ball";
        Star = 2, "star";
        Creeper = 3, "creeper";
        Burst = 4, "burst";
    }
}

record! {
    /// `firework_explosion` (also the entries of `fireworks`).
    pub struct FireworkExplosion {
        /// The shape.
        pub shape: FireworkShape => req "shape",
        /// RGB colors.
        pub colors: Vec<i32> => def "colors" = Vec::new(),
        /// RGB colors faded to.
        pub fade_colors: Vec<i32> => def "fade_colors" = Vec::new(),
        /// Whether it leaves a trail.
        pub has_trail: bool => def "has_trail" = false,
        /// Whether it twinkles.
        pub has_twinkle: bool => def "has_twinkle" = false,
    }
}
wire_record!(FireworkExplosion {
    shape: Same,
    colors: List<Int>,
    fade_colors: List<Int>,
    has_trail: Bool,
    has_twinkle: Bool,
});

fn check_fireworks(v: &Fireworks) -> Result<()> {
    check_int(v.flight_duration, 0, 255).map_err(|e| e.at("flight_duration"))?;
    check_list_size(v.explosions.len(), 0, 256).map_err(|e| e.at("explosions"))
}

/// `fireworks`: a rocket's flight duration and explosions.
#[derive(Debug, Clone, PartialEq)]
pub struct Fireworks {
    /// Flight duration (gunpowder count, 0..=255).
    pub flight_duration: i32,
    /// Explosions (at most 256).
    pub explosions: Vec<FireworkExplosion>,
}

/// The flight duration is an unsigned byte (a byte on disk and in hashes).
impl Codec for Fireworks {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        check_fireworks(self)?;
        let mut w = MapWriter::new(ops);
        w.def(
            "flight_duration",
            &UnsignedByte(self.flight_duration),
            &UnsignedByte(0),
        )?;
        w.def("explosions", &self.explosions, &Vec::new())?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let decoded = Self {
            flight_duration: r.def("flight_duration", UnsignedByte(0))?.0,
            explosions: r.def("explosions", Vec::new())?,
        };
        check_fireworks(&decoded)?;
        Ok(decoded)
    }
}
wire_record!(Fireworks {
    flight_duration: VarInt,
    explosions: List<Same, 256>,
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::Codec;
    use crate::components::deep::tests::round_trip;
    use crate::ops::{JsonOps, NbtOps};
    use plank_nbt::{Compound, Tag};
    use serde_json::json;

    #[test]
    fn fireworks_round_trip() {
        round_trip::<Fireworks>(&json!({"flight_duration": 1}));
        round_trip::<Fireworks>(&json!({
            "explosions": [{"shape": "creeper", "colors": [255, 16_711_680], "has_trail": true}]
        }));
        round_trip::<FireworkExplosion>(&json!({"shape": "burst", "fade_colors": [1]}));
        // The flight duration is an unsigned byte: the low byte of any number, a byte on disk.
        let wrapped = Fireworks::decode(&JsonOps, &json!({"flight_duration": 256 + 3})).unwrap();
        assert_eq!(wrapped.flight_duration, 3);
        assert_eq!(
            Fireworks::decode(
                &NbtOps,
                &Tag::Compound(Compound::from_iter([(
                    "flight_duration".to_owned(),
                    Tag::Byte(-1)
                )]))
            )
            .map(|f| f.flight_duration),
            Ok(255)
        );
        let nbt = wrapped.encode(&NbtOps).unwrap();
        assert_eq!(
            nbt,
            Tag::Compound(Compound::from_iter([(
                "flight_duration".to_owned(),
                Tag::Byte(3)
            )]))
        );
        let mut too_long = wrapped;
        too_long.flight_duration = 256;
        assert!(too_long.encode(&JsonOps).is_err());
        assert!(FireworkExplosion::decode(&JsonOps, &json!({"shape": "square"})).is_err());
    }
}
