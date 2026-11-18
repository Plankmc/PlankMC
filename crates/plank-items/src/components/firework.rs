//! Fireworks and firework explosions.

use crate::codec::{Result, check_int, check_list_size};
use crate::components::deep::named_enum;
use crate::components::scalar::OutOfRange;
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

record! {
    /// `fireworks`: a rocket's flight duration and explosions.
    pub struct Fireworks {
        /// Flight duration (gunpowder count, 0..=255).
        pub flight_duration: i32 => def "flight_duration" = 0,
        /// Explosions (at most 256).
        pub explosions: Vec<FireworkExplosion> => def "explosions" = Vec::new(),
    }
    check = check_fireworks;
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
    use crate::ops::JsonOps;
    use serde_json::json;

    #[test]
    fn fireworks_round_trip() {
        round_trip::<Fireworks>(&json!({"flight_duration": 1}));
        round_trip::<Fireworks>(&json!({
            "explosions": [{"shape": "creeper", "colors": [255, 16_711_680], "has_trail": true}]
        }));
        round_trip::<FireworkExplosion>(&json!({"shape": "burst", "fade_colors": [1]}));
        assert!(Fireworks::decode(&JsonOps, &json!({"flight_duration": 256})).is_err());
        assert!(FireworkExplosion::decode(&JsonOps, &json!({"shape": "square"})).is_err());
    }
}
