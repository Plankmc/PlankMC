//! Particles sent by the server: `minecraft:level_particles` (`ClientboundLevelParticlesPacket`)
//! with the one particle option M9b sends, the trail of an eyeblossom that opens or closes (M9b
//! design §2, D12).
//!
//! The particle comes first on the wire: the `minecraft:particle_type` registry id, then the
//! fields of that type's option. Only the types in [`ParticleOptions`] are modelled; any other
//! id fails to decode, because the length of an option depends on its type and the rest of the
//! packet follows it.

use plank_types::Vec3;

use crate::ids::play::clientbound as cb;
use crate::types::VarInt;
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// Ids of the `minecraft:particle_type` registry for the options Plank encodes.
pub mod particle_type {
    /// `minecraft:trail` ([`TrailParticle`](super::TrailParticle)).
    pub const TRAIL: i32 = 59;
}

/// How the client scatters a burst of particles (`RandomizationType`, a `VarInt` id).
pub mod particle_randomization {
    /// Offsets and speeds drawn the classic way (every server-sent burst of vanilla's
    /// `sendParticles` without an explicit type).
    pub const DEFAULT: i32 = 0;
    /// The alternative offset distribution.
    pub const ALTERNATIVE: i32 = 1;
    /// The alternative distribution, with per-axis speeds.
    pub const ALTERNATIVE_WITH_SPEED: i32 = 2;
}

/// The option of `minecraft:trail` (`TrailParticleOption`): a particle that flies from where it
/// spawns to `target` during `duration` ticks, tinted `color`.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode)]
pub struct TrailParticle {
    /// Where the particle ends (three doubles).
    pub target: Vec3,
    /// The tint as `0xRRGGBB` (a plain int).
    pub color: i32,
    /// Lifetime in ticks (a `VarInt`, positive).
    pub duration: VarInt,
}

/// A particle type with its option (`ParticleTypes.STREAM_CODEC`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParticleOptions {
    /// `minecraft:trail`.
    Trail(TrailParticle),
}

impl ParticleOptions {
    /// The `minecraft:particle_type` registry id.
    pub const fn type_id(&self) -> i32 {
        match self {
            Self::Trail(_) => particle_type::TRAIL,
        }
    }
}

impl Encode for ParticleOptions {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.type_id()).encode(out)?;
        match self {
            Self::Trail(trail) => trail.encode(out),
        }
    }
}

impl Decode for ParticleOptions {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            particle_type::TRAIL => Ok(Self::Trail(TrailParticle::decode(input)?)),
            other => Err(DecodeError::InvalidValue {
                what: "particle type (only minecraft:trail is modelled)",
                value: other.into(),
            }),
        }
    }
}

/// `minecraft:level_particles`: `count` particles around a position, or one particle with a
/// velocity when `count` is 0 (`ClientboundLevelParticlesPacket`).
///
/// The server sends it to every player of the level within 32 blocks of the position (512 with
/// `override_limiter`). An eyeblossom's trail is one particle at the block centre with no
/// spread and no speed.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::LEVEL_PARTICLES)]
pub struct LevelParticles {
    /// The particle and its option.
    pub particle: ParticleOptions,
    /// Shown even with the client's particle setting at minimal, and up to 512 blocks away.
    pub override_limiter: bool,
    /// Shown even with the client's particle setting at decreased.
    pub always_show: bool,
    /// Position X.
    pub x: f64,
    /// Position Y.
    pub y: f64,
    /// Position Z.
    pub z: f64,
    /// Spread along X (a Gaussian's standard deviation; a velocity component when `count` is
    /// 0).
    pub x_dist: f32,
    /// Spread along Y.
    pub y_dist: f32,
    /// Spread along Z.
    pub z_dist: f32,
    /// Maximum speed along X.
    pub x_max_speed: f32,
    /// Maximum speed along Y.
    pub y_max_speed: f32,
    /// Maximum speed along Z.
    pub z_max_speed: f32,
    /// How many particles.
    pub count: VarInt,
    /// See [`particle_randomization`].
    pub randomization: VarInt,
}

impl LevelParticles {
    /// One particle at `(x, y, z)` with no spread and no speed (vanilla's `sendParticles` with
    /// count 1 and zero offsets and speed, as an eyeblossom sends its trail).
    pub const fn single(particle: ParticleOptions, x: f64, y: f64, z: f64) -> Self {
        Self {
            particle,
            override_limiter: false,
            always_show: false,
            x,
            y,
            z,
            x_dist: 0.0,
            y_dist: 0.0,
            z_dist: 0.0,
            x_max_speed: 0.0,
            y_max_speed: 0.0,
            z_max_speed: 0.0,
            count: VarInt(1),
            randomization: VarInt(particle_randomization::DEFAULT),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_exact, encode_packet};

    fn trail() -> LevelParticles {
        LevelParticles::single(
            ParticleOptions::Trail(TrailParticle {
                target: Vec3::new(4.75, -58.5, 4.25),
                color: 0x00FC_7812,
                duration: VarInt(30),
            }),
            4.5,
            -59.5,
            4.5,
        )
    }

    #[test]
    fn m9b_particles_trail_layout() {
        let packet = trail();
        let bytes = encode_packet(&packet).unwrap();
        // Packet id, then the particle type and the trail's target, color and duration.
        assert_eq!(bytes[0], 48);
        assert_eq!(bytes[1], 59);
        assert_eq!(bytes[2..10], 4.75f64.to_be_bytes());
        assert_eq!(bytes[10..18], (-58.5f64).to_be_bytes());
        assert_eq!(bytes[18..26], 4.25f64.to_be_bytes());
        assert_eq!(bytes[26..30], [0x00, 0xFC, 0x78, 0x12]);
        assert_eq!(bytes[30], 30);
        // The two flags, the position, six floats, the count and the randomization type.
        assert_eq!(bytes[31..33], [0, 0]);
        assert_eq!(bytes[33..41], 4.5f64.to_be_bytes());
        assert_eq!(bytes[57..81], [0; 24]);
        assert_eq!(bytes[81..], [1, 0]);
        assert_eq!(bytes.len(), 83);
        assert_eq!(decode_exact::<LevelParticles>(&bytes[1..]).unwrap(), packet);
    }

    #[test]
    fn m9b_particles_other_types_are_refused() {
        let mut bytes = encode_packet(&trail()).unwrap();
        // `minecraft:angry_villager` (id 0) has no option: the rest cannot be delimited.
        bytes[1] = 0;
        assert!(decode_exact::<LevelParticles>(&bytes[1..]).is_err());
    }
}
