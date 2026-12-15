//! `minecraft:explode` (`ClientboundExplodePacket`, M10 design §2): one explosion as a player
//! sees it, sent to every player of the level within 64 blocks of the centre.
//!
//! The client draws the explosion particle at the centre, plays the sound, scatters
//! `block_count` particles drawn from the weighted block-particle list over the blast, and adds
//! `player_knockback` to its own motion. The block changes and pushed entities travel in their
//! own packets.

use plank_types::Vec3;

use super::block::SoundEventRef;
use super::particles::ParticleOptions;
use crate::ids::play::clientbound as cb;
use crate::types::VarInt;
use crate::{Decode, Encode, Packet};

/// `minecraft:sound_event` ids Plank uses for explosions.
pub mod explosion_sound {
    /// `minecraft:entity.generic.explode`.
    pub const GENERIC_EXPLODE: i32 = 501;
}

/// A particle of the block-particle list (`ExplosionParticleInfo`): its option, a size factor
/// and a speed factor.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode)]
pub struct ExplosionParticleInfo {
    /// The particle.
    pub particle: ParticleOptions,
    /// Size factor (1 by default).
    pub scaling: f32,
    /// Speed factor (1 by default).
    pub speed: f32,
}

/// One entry of a weighted list (`Weighted`): the value, then its weight as a `VarInt`.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode)]
pub struct WeightedExplosionParticle {
    /// The particle.
    pub info: ExplosionParticleInfo,
    /// The weight (positive).
    pub weight: VarInt,
}

/// `minecraft:explode`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::EXPLODE)]
pub struct Explode {
    /// The centre (three doubles).
    pub center: Vec3,
    /// The radius (TNT 4).
    pub radius: f32,
    /// How many blocks the explosion destroyed or would destroy (a plain `i32`), the number of
    /// block particles the client draws.
    pub block_count: i32,
    /// The knockback this player receives, when the explosion pushed it (three doubles).
    pub player_knockback: Option<Vec3>,
    /// The particle at the centre: [`ParticleOptions::EXPLOSION`] for a small or harmless
    /// explosion, [`ParticleOptions::EXPLOSION_EMITTER`] otherwise.
    pub explosion_particle: ParticleOptions,
    /// The sound (a sound event holder).
    pub explosion_sound: SoundEventRef,
    /// The weighted block-particle list (`WeightedList`, a `VarInt` length then the entries).
    pub block_particles: Vec<WeightedExplosionParticle>,
    /// Whether the client plays the sound (false when the source entity is silent).
    pub play_sound: bool,
}

impl Explode {
    /// The block-particle list of every vanilla explosion except wind charges: `poof` at
    /// half size and `smoke`, both of weight 1 and speed 1, in that order.
    pub const fn default_block_particles() -> [WeightedExplosionParticle; 2] {
        [
            WeightedExplosionParticle {
                info: ExplosionParticleInfo {
                    particle: ParticleOptions::POOF,
                    scaling: 0.5,
                    speed: 1.0,
                },
                weight: VarInt(1),
            },
            WeightedExplosionParticle {
                info: ExplosionParticleInfo {
                    particle: ParticleOptions::SMOKE,
                    scaling: 1.0,
                    speed: 1.0,
                },
                weight: VarInt(1),
            },
        ]
    }

    /// A default explosion as seen by one player: the generic sound, the default block
    /// particles, and the sound played.
    pub fn new(
        center: Vec3,
        radius: f32,
        block_count: i32,
        player_knockback: Option<Vec3>,
        explosion_particle: ParticleOptions,
    ) -> Self {
        Self {
            center,
            radius,
            block_count,
            player_knockback,
            explosion_particle,
            explosion_sound: SoundEventRef::Registry(explosion_sound::GENERIC_EXPLODE),
            block_particles: Self::default_block_particles().to_vec(),
            play_sound: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::play::particles::particle_type;
    use crate::{decode_exact, encode_packet};
    use proptest::prelude::*;

    #[test]
    fn explode_particle_list_layout() {
        let packet = Explode::new(
            Vec3::new(0.5, -60.0, 0.5),
            4.0,
            12,
            Some(Vec3::new(0.0, 0.25, -1.0)),
            ParticleOptions::EXPLOSION_EMITTER,
        );
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(bytes[0], 37);
        assert_eq!(bytes[1..9], 0.5f64.to_be_bytes());
        assert_eq!(bytes[9..17], (-60.0f64).to_be_bytes());
        assert_eq!(bytes[25..29], 4.0f32.to_be_bytes());
        assert_eq!(bytes[29..33], [0, 0, 0, 12]);
        // The knockback: present, then three doubles.
        assert_eq!(bytes[33], 1);
        assert_eq!(bytes[42..50], 0.25f64.to_be_bytes());
        let mut at = 58;
        // The centre particle (no option), then the sound holder: id + 1 = 502.
        assert_eq!(bytes[at], 29);
        assert_eq!(bytes[at + 1..at + 3], [0xF6, 0x03]);
        at += 3;
        // Two weighted entries: particle id, scaling, speed, weight.
        assert_eq!(bytes[at], 2);
        at += 1;
        assert_eq!(bytes[at], 69);
        assert_eq!(bytes[at + 1..at + 5], 0.5f32.to_be_bytes());
        assert_eq!(bytes[at + 5..at + 9], 1.0f32.to_be_bytes());
        assert_eq!(bytes[at + 9], 1);
        at += 10;
        assert_eq!(bytes[at], 72);
        assert_eq!(bytes[at + 1..at + 5], 1.0f32.to_be_bytes());
        assert_eq!(bytes[at + 5..at + 9], 1.0f32.to_be_bytes());
        assert_eq!(bytes[at + 9], 1);
        at += 10;
        // The sound flag ends the packet.
        assert_eq!(bytes[at..], [1]);
        assert_eq!(decode_exact::<Explode>(&bytes[1..]).unwrap(), packet);

        // Without knockback, the option is one zero byte.
        let quiet = Explode {
            player_knockback: None,
            play_sound: false,
            explosion_particle: ParticleOptions::EXPLOSION,
            ..packet
        };
        let bytes = encode_packet(&quiet).unwrap();
        assert_eq!(bytes[33..35], [0, 30]);
        assert_eq!(*bytes.last().unwrap(), 0);
        assert_eq!(decode_exact::<Explode>(&bytes[1..]).unwrap(), quiet);
    }

    #[test]
    fn m10_explode_refuses_unmodelled_particles() {
        let mut bytes = encode_packet(&Explode::new(
            Vec3::ZERO,
            4.0,
            0,
            None,
            ParticleOptions::EXPLOSION,
        ))
        .unwrap();
        // `minecraft:dust` (21, an option with a colour) cannot be delimited.
        bytes[34] = 21;
        assert!(decode_exact::<Explode>(&bytes[1..]).is_err());
    }

    fn arb_simple() -> impl Strategy<Value = ParticleOptions> {
        proptest::sample::select(particle_type::SIMPLE.to_vec()).prop_map(ParticleOptions::Simple)
    }

    proptest! {
        #[test]
        fn m10_explode_round_trip(
            center in (-3.0e7f64..3.0e7, -64.0f64..320.0, -3.0e7f64..3.0e7),
            radius in 0.0f32..16.0,
            block_count in 0..10_000i32,
            knockback in proptest::option::of((-10.0f64..10.0, -10.0f64..10.0, -10.0f64..10.0)),
            particle in arb_simple(),
            sound in 0..2000i32,
            entries in proptest::collection::vec((arb_simple(), 0.0f32..4.0, 0.0f32..4.0, 1..10i32), 0..4),
            play_sound in any::<bool>(),
        ) {
            let packet = Explode {
                center: Vec3::new(center.0, center.1, center.2),
                radius,
                block_count,
                player_knockback: knockback.map(|(x, y, z)| Vec3::new(x, y, z)),
                explosion_particle: particle,
                explosion_sound: SoundEventRef::Registry(sound),
                block_particles: entries
                    .into_iter()
                    .map(|(particle, scaling, speed, weight)| WeightedExplosionParticle {
                        info: ExplosionParticleInfo { particle, scaling, speed },
                        weight: VarInt(weight),
                    })
                    .collect(),
                play_sound,
            };
            let bytes = encode_packet(&packet).unwrap();
            prop_assert_eq!(decode_exact::<Explode>(&bytes[1..]).unwrap(), packet);
        }
    }
}
