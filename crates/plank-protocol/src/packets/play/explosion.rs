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
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct ExplosionParticleInfo {
    /// The particle.
    pub particle: ParticleOptions,
    /// Size factor (1 by default).
    pub scaling: f32,
    /// Speed factor (1 by default).
    pub speed: f32,
}

/// One entry of a weighted list (`Weighted`): the value, then its weight as a `VarInt`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct WeightedExplosionParticle {
    /// The particle.
    pub info: ExplosionParticleInfo,
    /// The weight (positive).
    pub weight: VarInt,
}

/// `minecraft:explode`.
#[derive(Debug, Clone, PartialEq, Packet)]
#[packet(id = cb::EXPLODE)]
pub struct Explode {
    /// The centre (three doubles).
    pub center: Vec3,
    /// The radius (TNT 4).
    pub radius: f32,
    /// How many blocks the explosion destroyed or would destroy (a plain `i32`), the number of
    /// block particles the client draws.
    pub block_count: i32,
    /// 26.3 only: the knockback this player receives, when the explosion pushed it (three
    /// doubles). 26.4 sends it as `add_entity_motion` instead.
    pub player_knockback: Option<Vec3>,
    /// The particle at the centre: [`ParticleOptions::EXPLOSION`] for a small or harmless
    /// explosion, [`ParticleOptions::EXPLOSION_EMITTER`] otherwise. 26.4's field is optional.
    pub explosion_particle: Option<ParticleOptions>,
    /// The sound (a sound event holder). 26.4's field is optional (a silent source).
    pub explosion_sound: Option<SoundEventRef>,
    /// The weighted block-particle list (`WeightedList`, a `VarInt` length then the entries).
    pub block_particles: Vec<WeightedExplosionParticle>,
    /// 26.3 only: whether the client plays the sound (false when the source entity is silent);
    /// 26.4 plays it when it is present.
    pub play_sound: bool,
}

/// Whether the packet being written has 26.4's form (optional particle and sound, no
/// knockback and no play-sound flag).
fn writes_explosion_option() -> bool {
    // The in-process form is the 26.3 superset (it keeps the knockback and the play-sound
    // flag), like `SpawnInfo`: only a translated payload writes 26.4's form.
    crate::types::packet_encode_version()
        .is_some_and(|version| version.at_least(plank_data::GameVersion::V26_4))
}

/// Whether the packet being read has 26.4's form.
fn reads_explosion_option() -> bool {
    crate::types::stack_decode_version()
        .is_some_and(|version| version.at_least(plank_data::GameVersion::V26_4))
}

impl Encode for Explode {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), crate::EncodeError> {
        self.center.encode(out)?;
        self.radius.encode(out)?;
        self.block_count.encode(out)?;
        if writes_explosion_option() {
            self.explosion_particle.encode(out)?;
            // 26.4 has no play flag: a silent source sends no sound at all.
            if self.play_sound {
                self.explosion_sound.encode(out)?;
            } else {
                Option::<SoundEventRef>::None.encode(out)?;
            }
        } else {
            self.player_knockback.encode(out)?;
            // 26.3's fields are not optional; the translation fills an absent one.
            self.explosion_particle
                .clone()
                .unwrap_or(ParticleOptions::EXPLOSION)
                .encode(out)?;
            self.explosion_sound
                .clone()
                .unwrap_or(SoundEventRef::Registry(explosion_sound::GENERIC_EXPLODE))
                .encode(out)?;
        }
        self.block_particles.encode(out)?;
        if !writes_explosion_option() {
            self.play_sound.encode(out)?;
        }
        Ok(())
    }
}

impl Decode for Explode {
    fn decode(input: &mut &[u8]) -> Result<Self, crate::DecodeError> {
        let center = Vec3::decode(input)?;
        let radius = f32::decode(input)?;
        let block_count = i32::decode(input)?;
        let (player_knockback, explosion_particle, explosion_sound, play_sound) =
            if reads_explosion_option() {
                let particle = Option::<ParticleOptions>::decode(input)?;
                let sound = Option::<SoundEventRef>::decode(input)?;
                let play = sound.is_some();
                (None, particle, sound, play)
            } else {
                (
                    Option::<Vec3>::decode(input)?,
                    Some(ParticleOptions::decode(input)?),
                    Some(SoundEventRef::decode(input)?),
                    false,
                )
            };
        let block_particles = Vec::<WeightedExplosionParticle>::decode(input)?;
        let play_sound = if reads_explosion_option() {
            play_sound
        } else {
            bool::decode(input)?
        };
        Ok(Self {
            center,
            radius,
            block_count,
            player_knockback,
            explosion_particle,
            explosion_sound,
            block_particles,
            play_sound,
        })
    }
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
            explosion_particle: Some(explosion_particle),
            explosion_sound: Some(SoundEventRef::Registry(explosion_sound::GENERIC_EXPLODE)),
            block_particles: Self::default_block_particles().to_vec(),
            play_sound: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::GameVersion;

    use crate::packets::play::particles::particle_type;
    use crate::types::{with_packet_encode_version, with_stack_decode_version};
    use crate::{decode_exact, encode_packet};
    use proptest::prelude::*;

    /// `packet` as `version` writes it (id and body).
    fn encode_in(packet: &Explode, version: GameVersion) -> Vec<u8> {
        with_packet_encode_version(Some(version), || encode_packet(packet)).unwrap()
    }

    /// `packet` written and read back as `version` does it.
    fn round_trip_in(packet: &Explode, version: GameVersion) -> Explode {
        let bytes = encode_in(packet, version);
        with_stack_decode_version(Some(version), || decode_exact::<Explode>(&bytes[1..])).unwrap()
    }

    #[test]
    fn explode_particle_list_layout() {
        let packet = Explode::new(
            Vec3::new(0.5, -60.0, 0.5),
            4.0,
            12,
            Some(Vec3::new(0.0, 0.25, -1.0)),
            ParticleOptions::EXPLOSION_EMITTER,
        );
        let bytes = encode_in(&packet, GameVersion::V26_3);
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
        assert_eq!(
            with_stack_decode_version(Some(GameVersion::V26_3), || decode_exact::<Explode>(
                &bytes[1..]
            ))
            .unwrap(),
            packet
        );

        // Without knockback, the option is one zero byte.
        let quiet = Explode {
            player_knockback: None,
            play_sound: false,
            explosion_particle: Some(ParticleOptions::EXPLOSION),
            ..packet
        };
        let bytes = encode_in(&quiet, GameVersion::V26_3);
        assert_eq!(bytes[33..35], [0, 30]);
        assert_eq!(*bytes.last().unwrap(), 0);
        assert_eq!(
            with_stack_decode_version(Some(GameVersion::V26_3), || decode_exact::<Explode>(
                &bytes[1..]
            ))
            .unwrap(),
            quiet
        );
    }

    #[test]
    fn explode_26_4_writes_optional_particle_and_sound_without_knockback() {
        let packet = Explode::new(
            Vec3::new(0.5, -60.0, 0.5),
            4.0,
            12,
            Some(Vec3::new(0.0, 0.25, -1.0)),
            ParticleOptions::EXPLOSION_EMITTER,
        );
        let bytes = encode_in(&packet, GameVersion::V26_4);
        // No knockback option and no play-sound flag: the body is the centre, the radius, the
        // block count, the two present options and the block particles.
        let decoded = round_trip_in(&packet, GameVersion::V26_4);
        assert_eq!(
            decoded.player_knockback, None,
            "26.4 has no knockback field"
        );
        assert_eq!(decoded.explosion_particle, packet.explosion_particle);
        assert_eq!(decoded.explosion_sound, packet.explosion_sound);
        assert!(decoded.play_sound, "a present sound is played");

        // A silent source: the sound is absent (and nothing is played).
        let silent = Explode {
            explosion_sound: None,
            ..packet
        };
        let decoded = round_trip_in(&silent, GameVersion::V26_4);
        assert_eq!(decoded.explosion_sound, None);
        assert!(!decoded.play_sound);
        assert_eq!(bytes[0], 37);
    }

    #[test]
    fn m10_explode_refuses_unmodelled_particles() {
        let mut bytes = encode_in(
            &Explode::new(Vec3::ZERO, 4.0, 0, None, ParticleOptions::EXPLOSION),
            GameVersion::V26_3,
        );
        // `minecraft:dust` (21, an option with a colour) cannot be delimited.
        bytes[34] = 21;
        assert!(
            with_stack_decode_version(Some(GameVersion::V26_3), || decode_exact::<Explode>(
                &bytes[1..]
            ))
            .is_err()
        );
    }

    fn arb_simple() -> impl Strategy<Value = ParticleOptions> {
        // The 26.4-only freezing has no 26.3 wire id, so the 26.3 round trip skips it.
        let ids: Vec<i32> = particle_type::SIMPLE
            .iter()
            .copied()
            .filter(|id| *id != particle_type::FREEZING)
            .collect();
        proptest::sample::select(ids).prop_map(ParticleOptions::Simple)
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
                explosion_particle: Some(particle),
                explosion_sound: Some(SoundEventRef::Registry(sound)),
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
            // The in-process form is the 26.3 superset: it keeps every field.
            prop_assert_eq!(decode_exact::<Explode>(&bytes[1..]).unwrap(), packet.clone());
            // 26.4 has no knockback field and plays a present sound.
            let modern = round_trip_in(&packet, GameVersion::V26_4);
            prop_assert_eq!(modern.player_knockback, None);
            // A silent source writes no sound in 26.4.
            let expected_sound = packet.play_sound.then(|| packet.explosion_sound.clone()).flatten();
            prop_assert_eq!(modern.play_sound, modern.explosion_sound.is_some());
            prop_assert_eq!(modern.explosion_sound, expected_sound);
            prop_assert_eq!(modern.explosion_particle, packet.explosion_particle.clone());
            // The 26.3 session form keeps every field.
            let old = round_trip_in(&packet, GameVersion::V26_3);
            prop_assert_eq!(old.player_knockback, packet.player_knockback);
            prop_assert_eq!(old.play_sound, packet.play_sound);
            prop_assert_eq!(old.block_particles, packet.block_particles);
        }
    }
}
