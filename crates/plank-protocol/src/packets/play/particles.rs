//! Particles sent by the server: `minecraft:level_particles` (`ClientboundLevelParticlesPacket`)
//! with the trail of an eyeblossom that opens or closes (M9b design §2, D12) and the option-less
//! particles of M10: combat's damage indicator, sweep and crit particles, and the explosion
//! particles of `minecraft:explode` (M10 design §2), and the status-effect particles of a living
//! entity's synched particle list (M10 design D27: `minecraft:entity_effect` with its colour and
//! the option-less particles of the effects that have their own), and the block dust of a
//! landing (`minecraft:block`, M10 design D31).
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
    /// `minecraft:block` (a block state option): the dust of a landing.
    pub const BLOCK: i32 = 1;
    /// `minecraft:bubble` (no option): a fishing hook's bubbles.
    pub const BUBBLE: i32 = 3;
    /// `minecraft:crit` (no option).
    pub const CRIT: i32 = 13;
    /// `minecraft:damage_indicator` (no option).
    pub const DAMAGE_INDICATOR: i32 = 14;
    /// `minecraft:dragon_breath` (`PowerParticleOption`): the dragon's breath cloud.
    pub const DRAGON_BREATH: i32 = 15;
    /// `minecraft:enchanted_hit` (no option).
    pub const ENCHANTED_HIT: i32 = 25;
    /// `minecraft:entity_effect` (a colour option): the particles of most status effects.
    pub const ENTITY_EFFECT: i32 = 28;
    /// `minecraft:explosion_emitter` (no option): the large explosion.
    pub const EXPLOSION_EMITTER: i32 = 29;
    /// `minecraft:explosion` (no option): the small explosion.
    pub const EXPLOSION: i32 = 30;
    /// `minecraft:gust` (no option).
    pub const GUST: i32 = 32;
    /// `minecraft:small_gust` (no option): wind charged.
    pub const SMALL_GUST: i32 = 33;
    /// `minecraft:gust_emitter_large` (no option).
    pub const GUST_EMITTER_LARGE: i32 = 34;
    /// `minecraft:gust_emitter_small` (no option).
    pub const GUST_EMITTER_SMALL: i32 = 35;
    /// `minecraft:fishing` (no option): a fish's wake at a fishing hook.
    pub const FISHING: i32 = 39;
    /// `minecraft:infested` (no option): infested.
    pub const INFESTED: i32 = 41;
    /// `minecraft:trail` ([`TrailParticle`](super::TrailParticle)).
    pub const TRAIL: i32 = 60;
    /// `minecraft:vibration` (`VibrationParticle`): the signal flying to a listener.
    pub const VIBRATION: i32 = 59;
    /// `minecraft:item_slime` (no option): oozing.
    pub const ITEM_SLIME: i32 = 63;
    /// `minecraft:item_cobweb` (no option): weaving.
    pub const ITEM_COBWEB: i32 = 64;
    /// `minecraft:note` (no option): a jukebox's note.
    pub const NOTE: i32 = 68;
    /// `minecraft:poof` (no option).
    pub const POOF: i32 = 69;
    /// `minecraft:smoke` (no option).
    pub const SMOKE: i32 = 72;
    /// `minecraft:soul` (no option): Soul Speed's tick particles.
    pub const SOUL: i32 = 52;
    /// `minecraft:sweep_attack` (no option).
    pub const SWEEP_ATTACK: i32 = 77;
    /// `minecraft:splash` (no option): a fish stirring the water.
    pub const SPLASH: i32 = 80;
    /// `minecraft:raid_omen` (no option).
    pub const RAID_OMEN: i32 = 123;
    /// `minecraft:trial_omen` (no option).
    pub const TRIAL_OMEN: i32 = 124;
    /// `minecraft:current_down`: no option in 26.3, a radius in 26.4.
    pub const CURRENT_DOWN: i32 = 83;
    /// `minecraft:bubble_column_up`: no option in 26.3, a pop chance in 26.4.
    pub const BUBBLE_COLUMN_UP: i32 = 84;
    /// `minecraft:block_marker` (a block state option).
    pub const BLOCK_MARKER: i32 = 2;
    /// `minecraft:geyser` (a water-blocks count).
    pub const GEYSER: i32 = 7;
    /// `minecraft:geyser_base`.
    pub const GEYSER_BASE: i32 = 8;
    /// `minecraft:geyser_poof`.
    pub const GEYSER_POOF: i32 = 9;
    /// `minecraft:geyser_plume`.
    pub const GEYSER_PLUME: i32 = 10;
    /// `minecraft:dust` (a colour and a scale).
    pub const DUST: i32 = 21;
    /// `minecraft:dust_color_transition` (two colours and a scale).
    pub const DUST_COLOR_TRANSITION: i32 = 22;
    /// `minecraft:effect` (a colour and a power).
    pub const EFFECT: i32 = 23;
    /// `minecraft:falling_dust` (a block state option).
    pub const FALLING_DUST: i32 = 37;
    /// `minecraft:tinted_leaves` (a colour option).
    pub const TINTED_LEAVES: i32 = 47;
    /// `minecraft:sculk_charge` (a roll).
    pub const SCULK_CHARGE: i32 = 49;
    /// `minecraft:flash` (a colour option).
    pub const FLASH: i32 = 53;
    /// `minecraft:instant_effect` (a colour and a power).
    pub const INSTANT_EFFECT: i32 = 57;
    /// `minecraft:item` (an item stack template).
    pub const ITEM: i32 = 58;
    /// `minecraft:shriek` (a delay).
    pub const SHRIEK: i32 = 115;
    /// `minecraft:dust_pillar` (a block state option).
    pub const DUST_PILLAR: i32 = 121;
    /// `minecraft:block_crumble` (a block state option).
    pub const BLOCK_CRUMBLE: i32 = 125;
    /// `minecraft:freezing` (26.4 only): the option-less type at the 26.4 index.
    pub const FREEZING: i32 = 31;

    /// Every option-less (`SimpleParticleType`) canonical id: the whole 26.4 registry
    /// minus the types that carry an option (including `SOUL`).
    pub const SIMPLE: [i32; 104] = [
        0, 3, 4, 5, 6, 11, 12, 13, 14, 16, 17, 18, 19, 20, 24, 25, 26, 27, 29, 30, 31, 32, 33, 34,
        35, 36, 38, 39, 40, 41, 42, 43, 44, 45, 46, 48, 50, 51, 52, 54, 55, 56, 61, 62, 63, 64, 65,
        66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 85, 86, 87, 88, 89, 90,
        91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110,
        111, 112, 113, 114, 116, 117, 118, 119, 120, 122, 123, 124, 126, 127,
    ];

    /// The block-state particle types besides `block` itself.
    pub const BLOCK_STATES: [i32; 4] = [BLOCK_MARKER, FALLING_DUST, DUST_PILLAR, BLOCK_CRUMBLE];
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

/// Ids of the `minecraft:position_source_type` registry.
pub mod position_source_type {
    /// `minecraft:block` (a packed block position long).
    pub const BLOCK: i32 = 0;
    /// `minecraft:entity` (an entity id and a vertical offset).
    pub const ENTITY: i32 = 1;
}

/// Where a vibration is going (`PositionSource`), as its stream codec writes it: the registry
/// id of the type, then its fields.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PositionSource {
    /// A block position, packed like `BlockPos.asLong` (a big-endian long).
    Block(i64),
    /// An entity, by network id, with a vertical offset.
    Entity {
        /// The entity id.
        id: VarInt,
        /// The vertical offset (`yOffset`).
        y_offset: f32,
    },
}

impl Encode for PositionSource {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match *self {
            Self::Block(pos) => {
                VarInt(position_source_type::BLOCK).encode(out)?;
                pos.encode(out)
            }
            Self::Entity { id, y_offset } => {
                VarInt(position_source_type::ENTITY).encode(out)?;
                id.encode(out)?;
                y_offset.encode(out)
            }
        }
    }
}

impl Decode for PositionSource {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            position_source_type::BLOCK => Ok(Self::Block(i64::decode(input)?)),
            position_source_type::ENTITY => Ok(Self::Entity {
                id: VarInt::decode(input)?,
                y_offset: f32::decode(input)?,
            }),
            other => Err(DecodeError::InvalidValue {
                what: "position source type (not modelled)",
                value: other.into(),
            }),
        }
    }
}

/// The option of `minecraft:vibration` (`VibrationParticleOption`): where the vibration flies
/// and how many ticks it takes.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode)]
pub struct VibrationParticle {
    /// Where it ends.
    pub destination: PositionSource,
    /// The arrival time in ticks (`arrivalInTicks`).
    pub arrival_ticks: VarInt,
}

/// A particle type with its option (`ParticleTypes.STREAM_CODEC`).
#[derive(Debug, Clone, PartialEq)]
pub enum ParticleOptions {
    /// `minecraft:trail`.
    Trail(TrailParticle),
    /// `minecraft:vibration`: the signal flying to a listener (M11c2 SC).
    Vibration(VibrationParticle),
    /// `minecraft:entity_effect` (`ColorParticleOption`): the colour as `0xAARRGGBB` (a plain
    /// int; status effects use alpha 255, or 38 when ambient).
    EntityEffect(u32),
    /// `minecraft:block` (`BlockParticleOption`): the block state id.
    Block(VarInt),
    /// `minecraft:dragon_breath` (`PowerParticleOption`): the type id and its power.
    Power(i32, f32),
    /// A type without an option: only its id is written. The id must be one of
    /// [`particle_type::SIMPLE`]; encoding any other id is an error.
    Simple(i32),
    /// `minecraft:current_down` (26.4): the water current's radius (no option in 26.3).
    CurrentDown(f32),
    /// `minecraft:bubble_column_up` (26.4): the bubble's pop chance (no option in 26.3).
    BubbleColumnUp(f32),
    /// A block-state particle other than `block` (`block_marker`, `falling_dust`,
    /// `dust_pillar`, `block_crumble`): its type id and the block state.
    BlockParticle {
        /// The particle type id.
        type_id: i32,
        /// The block state id.
        state: VarInt,
    },
    /// A colour particle other than `entity_effect` (`tinted_leaves`, `flash`): its
    /// type id and the colour as `0xAARRGGBB`.
    Colored {
        /// The particle type id.
        type_id: i32,
        /// The colour as `0xAARRGGBB`.
        argb: u32,
    },
    /// `minecraft:dust`: a `0xRRGGBB` colour and a scale.
    Dust {
        /// The colour as `0xRRGGBB`.
        color: i32,
        /// The scale.
        scale: f32,
    },
    /// `minecraft:dust_color_transition`: from/to `0xRRGGBB` colours and a scale.
    DustColorTransition {
        /// The starting colour.
        from: i32,
        /// The ending colour.
        to: i32,
        /// The scale.
        scale: f32,
    },
    /// `minecraft:effect` / `minecraft:instant_effect`: a colour and a power.
    Spell {
        /// The particle type id.
        type_id: i32,
        /// The colour (or -1).
        color: i32,
        /// The power.
        power: f32,
    },
    /// `minecraft:item`: an item stack template in wire form.
    Item(crate::types::EncodedStackTemplate),
    /// `minecraft:sculk_charge`: the roll.
    SculkCharge(f32),
    /// `minecraft:shriek`: the delay in ticks.
    Shriek(VarInt),
    /// `minecraft:geyser` / `minecraft:geyser_plume`: the water blocks count.
    Geyser {
        /// The particle type id.
        type_id: i32,
        /// How many water blocks the geyser bursts through.
        water_blocks: i32,
    },
    /// `minecraft:geyser_base` / `minecraft:geyser_poof`.
    GeyserBase {
        /// The particle type id.
        type_id: i32,
        /// How many water blocks the geyser bursts through.
        water_blocks: i32,
        /// The burst impulse base.
        burst_impulse_base: f32,
    },
    /// A simple particle only the other version has (`minecraft:item_snowball`, 26.3
    /// only), carried by name because the canonical registry has no id for it.
    Named(String),
}

impl ParticleOptions {
    /// `minecraft:damage_indicator`.
    pub const DAMAGE_INDICATOR: Self = Self::Simple(particle_type::DAMAGE_INDICATOR);
    /// `minecraft:sweep_attack`.
    pub const SWEEP_ATTACK: Self = Self::Simple(particle_type::SWEEP_ATTACK);
    /// `minecraft:explosion`.
    pub const EXPLOSION: Self = Self::Simple(particle_type::EXPLOSION);
    /// `minecraft:explosion_emitter`.
    pub const EXPLOSION_EMITTER: Self = Self::Simple(particle_type::EXPLOSION_EMITTER);
    /// `minecraft:poof`.
    pub const POOF: Self = Self::Simple(particle_type::POOF);
    /// `minecraft:smoke`.
    pub const SMOKE: Self = Self::Simple(particle_type::SMOKE);

    /// The `minecraft:particle_type` registry id (`-1` for [`Self::Named`], which has
    /// no canonical id).
    pub const fn type_id(&self) -> i32 {
        match self {
            Self::Trail(_) => particle_type::TRAIL,
            Self::Vibration(_) => particle_type::VIBRATION,
            Self::EntityEffect(_) => particle_type::ENTITY_EFFECT,
            Self::Block(_) => particle_type::BLOCK,
            Self::Power(id, _) | Self::Simple(id) => *id,
            Self::CurrentDown(_) => particle_type::CURRENT_DOWN,
            Self::BubbleColumnUp(_) => particle_type::BUBBLE_COLUMN_UP,
            Self::BlockParticle { type_id, .. }
            | Self::Colored { type_id, .. }
            | Self::Spell { type_id, .. }
            | Self::Geyser { type_id, .. }
            | Self::GeyserBase { type_id, .. } => *type_id,
            Self::Dust { .. } => particle_type::DUST,
            Self::DustColorTransition { .. } => particle_type::DUST_COLOR_TRANSITION,
            Self::Item(_) => particle_type::ITEM,
            Self::SculkCharge(_) => particle_type::SCULK_CHARGE,
            Self::Shriek(_) => particle_type::SHRIEK,
            Self::Named(_) => -1,
        }
    }
}

fn is_simple(id: i32) -> bool {
    particle_type::SIMPLE.contains(&id)
}

/// Whether the particle being written carries its 26.4 option (26.3's wire has none for the
/// types that gained one).
fn writes_particle_option() -> bool {
    crate::types::packet_encode_version()
        .is_none_or(|version| version.at_least(plank_data::GameVersion::V26_4))
}

/// Whether the particle being read carries its 26.4 option.
fn reads_particle_option() -> bool {
    crate::types::stack_decode_version()
        .is_none_or(|version| version.at_least(plank_data::GameVersion::V26_4))
}

/// Writes a particle type id, translated to the wire version when a payload is being encoded
/// for a session of another version.
fn encode_particle_type(id: i32, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    let id = match crate::types::packet_encode_version() {
        Some(to) if to != plank_data::translation::canonical_version() => {
            plank_data::translation::map_id(
                "minecraft:particle_type",
                id,
                plank_data::translation::canonical_version(),
                to,
            )
            .ok_or(EncodeError::InvalidValue(
                "particle type has no wire id in this version",
            ))?
        }
        _ => id,
    };
    VarInt(id).encode(out)
}

impl Encode for ParticleOptions {
    #[allow(clippy::too_many_lines, reason = "one arm per particle option kind")]
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::Trail(trail) => {
                encode_particle_type(particle_type::TRAIL, out)?;
                trail.encode(out)
            }
            Self::Vibration(vibration) => {
                encode_particle_type(particle_type::VIBRATION, out)?;
                vibration.encode(out)
            }
            Self::EntityEffect(argb) => {
                encode_particle_type(particle_type::ENTITY_EFFECT, out)?;
                argb.cast_signed().encode(out)
            }
            Self::Block(state) => {
                encode_particle_type(particle_type::BLOCK, out)?;
                state.encode(out)
            }
            Self::Power(id, power) => {
                encode_particle_type(*id, out)?;
                power.encode(out)
            }
            Self::CurrentDown(radius) => {
                encode_particle_type(particle_type::CURRENT_DOWN, out)?;
                if writes_particle_option() {
                    radius.encode(out)
                } else {
                    Ok(())
                }
            }
            Self::BubbleColumnUp(pop_chance) => {
                encode_particle_type(particle_type::BUBBLE_COLUMN_UP, out)?;
                if writes_particle_option() {
                    pop_chance.encode(out)
                } else {
                    Ok(())
                }
            }
            Self::BlockParticle { type_id, state } => {
                encode_particle_type(*type_id, out)?;
                state.encode(out)
            }
            Self::Colored { type_id, argb } => {
                encode_particle_type(*type_id, out)?;
                argb.cast_signed().encode(out)
            }
            Self::Dust { color, scale } => {
                encode_particle_type(particle_type::DUST, out)?;
                color.encode(out)?;
                scale.encode(out)
            }
            Self::DustColorTransition { from, to, scale } => {
                encode_particle_type(particle_type::DUST_COLOR_TRANSITION, out)?;
                from.encode(out)?;
                to.encode(out)?;
                scale.encode(out)
            }
            Self::Spell {
                type_id,
                color,
                power,
            } => {
                encode_particle_type(*type_id, out)?;
                color.encode(out)?;
                power.encode(out)
            }
            Self::Item(template) => {
                encode_particle_type(particle_type::ITEM, out)?;
                template.encode(out)
            }
            Self::SculkCharge(roll) => {
                encode_particle_type(particle_type::SCULK_CHARGE, out)?;
                roll.encode(out)
            }
            Self::Shriek(delay) => {
                encode_particle_type(particle_type::SHRIEK, out)?;
                delay.encode(out)
            }
            Self::Geyser {
                type_id,
                water_blocks,
            } => {
                encode_particle_type(*type_id, out)?;
                water_blocks.encode(out)
            }
            Self::GeyserBase {
                type_id,
                water_blocks,
                burst_impulse_base,
            } => {
                encode_particle_type(*type_id, out)?;
                water_blocks.encode(out)?;
                burst_impulse_base.encode(out)
            }
            Self::Named(name) => {
                let version = crate::types::packet_encode_version()
                    .unwrap_or_else(plank_data::translation::canonical_version);
                let id =
                    plank_data::registry::static_registry_for(version, "minecraft:particle_type")
                        .and_then(|registry| registry.id_of(name))
                        .and_then(|id| i32::try_from(id).ok())
                        .ok_or(EncodeError::InvalidValue(
                            "particle type has no wire id in this version",
                        ))?;
                VarInt(id).encode(out)
            }
            Self::Simple(id) if is_simple(*id) => encode_particle_type(*id, out),
            Self::Simple(_) => Err(EncodeError::InvalidValue(
                "particle type without an option that Plank does not model",
            )),
        }
    }
}

impl Decode for ParticleOptions {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let raw = VarInt::decode(input)?.0;
        // The particle type registry ids shift between versions; the option shape belongs to
        // the canonical type.
        let mapped = match crate::types::stack_decode_version() {
            Some(from) => plank_data::translation::map_id(
                "minecraft:particle_type",
                raw,
                from,
                plank_data::translation::canonical_version(),
            ),
            None => Some(raw),
        };
        let Some(id) = mapped else {
            // A type only the sending version has: today only 26.3's simple
            // `minecraft:item_snowball`, which has no canonical id.
            let from = crate::types::stack_decode_version()
                .unwrap_or_else(plank_data::translation::canonical_version);
            return match plank_data::translation::entry_name("minecraft:particle_type", from, raw) {
                Some("minecraft:item_snowball") => {
                    Ok(Self::Named("minecraft:item_snowball".to_owned()))
                }
                _ => Err(DecodeError::InvalidValue {
                    what: "particle type (not modelled)",
                    value: raw.into(),
                }),
            };
        };
        match id {
            particle_type::TRAIL => Ok(Self::Trail(TrailParticle::decode(input)?)),
            particle_type::VIBRATION => Ok(Self::Vibration(VibrationParticle::decode(input)?)),
            particle_type::ENTITY_EFFECT => {
                Ok(Self::EntityEffect(i32::decode(input)?.cast_unsigned()))
            }
            particle_type::BLOCK => Ok(Self::Block(VarInt::decode(input)?)),
            particle_type::DRAGON_BREATH => Ok(Self::Power(
                particle_type::DRAGON_BREATH,
                f32::decode(input)?,
            )),
            particle_type::CURRENT_DOWN => Ok(Self::CurrentDown(if reads_particle_option() {
                f32::decode(input)?
            } else {
                // 26.3's client has no option and uses its own constant.
                0.5
            })),
            particle_type::BUBBLE_COLUMN_UP => {
                Ok(Self::BubbleColumnUp(if reads_particle_option() {
                    f32::decode(input)?
                } else {
                    0.0
                }))
            }
            id @ (particle_type::BLOCK_MARKER
            | particle_type::FALLING_DUST
            | particle_type::DUST_PILLAR
            | particle_type::BLOCK_CRUMBLE) => Ok(Self::BlockParticle {
                type_id: id,
                state: VarInt::decode(input)?,
            }),
            id @ (particle_type::TINTED_LEAVES | particle_type::FLASH) => Ok(Self::Colored {
                type_id: id,
                argb: i32::decode(input)?.cast_unsigned(),
            }),
            particle_type::DUST => Ok(Self::Dust {
                color: i32::decode(input)?,
                scale: f32::decode(input)?,
            }),
            particle_type::DUST_COLOR_TRANSITION => Ok(Self::DustColorTransition {
                from: i32::decode(input)?,
                to: i32::decode(input)?,
                scale: f32::decode(input)?,
            }),
            id @ (particle_type::EFFECT | particle_type::INSTANT_EFFECT) => Ok(Self::Spell {
                type_id: id,
                color: i32::decode(input)?,
                power: f32::decode(input)?,
            }),
            particle_type::ITEM => Ok(Self::Item(crate::types::EncodedStackTemplate::decode(
                input,
            )?)),
            particle_type::SCULK_CHARGE => Ok(Self::SculkCharge(f32::decode(input)?)),
            particle_type::SHRIEK => Ok(Self::Shriek(VarInt::decode(input)?)),
            id @ (particle_type::GEYSER | particle_type::GEYSER_PLUME) => Ok(Self::Geyser {
                type_id: id,
                water_blocks: i32::decode(input)?,
            }),
            id @ (particle_type::GEYSER_BASE | particle_type::GEYSER_POOF) => {
                Ok(Self::GeyserBase {
                    type_id: id,
                    water_blocks: i32::decode(input)?,
                    burst_impulse_base: f32::decode(input)?,
                })
            }
            id if is_simple(id) => Ok(Self::Simple(id)),
            other => Err(DecodeError::InvalidValue {
                what: "particle type (not modelled)",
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
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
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

    #[test]
    fn current_down_and_bubble_column_up_options_are_26_4_only() {
        use plank_data::GameVersion;

        use crate::types::{with_packet_encode_version, with_stack_decode_version};

        for (particle, id, value) in [
            (
                ParticleOptions::CurrentDown(0.25),
                particle_type::CURRENT_DOWN,
                0.25f32,
            ),
            (
                ParticleOptions::BubbleColumnUp(0.75),
                particle_type::BUBBLE_COLUMN_UP,
                0.75,
            ),
        ] {
            // 26.4: the type id then the option.
            let mut modern = Vec::new();
            particle.encode(&mut modern).unwrap();
            let mut expected = Vec::new();
            VarInt(id).encode(&mut expected).unwrap();
            value.encode(&mut expected).unwrap();
            assert_eq!(modern, expected);
            assert_eq!(
                ParticleOptions::decode(&mut modern.as_slice()).unwrap(),
                particle
            );

            // 26.3: the type id only; the option is not on the wire.
            let mut older = Vec::new();
            with_packet_encode_version(Some(GameVersion::V26_3), || particle.encode(&mut older))
                .unwrap();
            let mut expected = Vec::new();
            VarInt(id).encode(&mut expected).unwrap();
            assert_eq!(older, expected);
            let decoded = with_stack_decode_version(Some(GameVersion::V26_3), || {
                ParticleOptions::decode(&mut older.as_slice())
            })
            .unwrap();
            assert_eq!(decoded.type_id(), id);
        }
    }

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
        assert_eq!(bytes[0], 49);
        assert_eq!(bytes[1], 60);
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
    fn m11c2_particles_vibration_layout() {
        // The particle id 59, the position source type 0, the packed block long, the ticks.
        let block = ParticleOptions::Vibration(VibrationParticle {
            destination: PositionSource::Block(plank_types::BlockPos::new(1, 2, 3).pack()),
            arrival_ticks: VarInt(40),
        });
        let mut out = Vec::new();
        block.encode(&mut out).unwrap();
        let mut expected = vec![59, 0];
        expected.extend_from_slice(&plank_types::BlockPos::new(1, 2, 3).pack().to_be_bytes());
        expected.push(40);
        assert_eq!(out, expected);
        assert_eq!(decode_exact::<ParticleOptions>(&out).unwrap(), block);

        // An entity destination: type 1, the entity id, the float offset, the ticks.
        let entity = ParticleOptions::Vibration(VibrationParticle {
            destination: PositionSource::Entity {
                id: VarInt(7),
                y_offset: 0.5,
            },
            arrival_ticks: VarInt(3),
        });
        let mut out = Vec::new();
        entity.encode(&mut out).unwrap();
        assert_eq!(out, [59, 1, 7, 0x3F, 0x00, 0x00, 0x00, 3]);
        assert_eq!(decode_exact::<ParticleOptions>(&out).unwrap(), entity);
        assert_eq!(entity.type_id(), particle_type::VIBRATION);
    }

    #[test]
    fn m10_particles_simple_types_layout() {
        let mut packet = LevelParticles::single(ParticleOptions::DAMAGE_INDICATOR, 1.0, 2.0, 3.0);
        packet.count = VarInt(4);
        packet.x_dist = 0.1;
        packet.x_max_speed = 0.2;
        let bytes = encode_packet(&packet).unwrap();
        // The id alone, then the two flags straight away.
        assert_eq!(bytes[..4], [49, 14, 0, 0]);
        assert_eq!(bytes.len(), 1 + 1 + 2 + 24 + 24 + 2);
        assert_eq!(decode_exact::<LevelParticles>(&bytes[1..]).unwrap(), packet);
        for id in particle_type::SIMPLE {
            let option = ParticleOptions::Simple(id);
            let mut out = Vec::new();
            option.encode(&mut out).unwrap();
            assert_eq!(decode_exact::<ParticleOptions>(&out).unwrap(), option);
        }
        // Ids with an option cannot be written as simple ones.
        let mut out = Vec::new();
        assert!(ParticleOptions::Simple(1).encode(&mut out).is_err());
        assert!(
            ParticleOptions::Simple(particle_type::TRAIL)
                .encode(&mut out)
                .is_err()
        );
    }

    #[test]
    fn m10_particles_entity_effect_colour() {
        // S10: instant health's particle, `1c ff f8 24 23`.
        let option = ParticleOptions::EntityEffect(0xFFF8_2423);
        let mut out = Vec::new();
        option.encode(&mut out).unwrap();
        assert_eq!(out, [0x1c, 0xff, 0xf8, 0x24, 0x23]);
        assert_eq!(decode_exact::<ParticleOptions>(&out).unwrap(), option);
        assert_eq!(option.type_id(), particle_type::ENTITY_EFFECT);
    }

    #[test]
    fn m10_particles_block_state() {
        // The landing dust of stone (state 1): the type id 1, then the state as a VarInt.
        let option = ParticleOptions::Block(VarInt(1));
        let mut out = Vec::new();
        option.encode(&mut out).unwrap();
        assert_eq!(out, [0x01, 0x01]);
        assert_eq!(decode_exact::<ParticleOptions>(&out).unwrap(), option);
        let wide = ParticleOptions::Block(VarInt(300));
        let mut out = Vec::new();
        wide.encode(&mut out).unwrap();
        assert_eq!(out, [0x01, 0xac, 0x02]);
        assert_eq!(decode_exact::<ParticleOptions>(&out).unwrap(), wide);
        assert_eq!(wide.type_id(), particle_type::BLOCK);
    }

    #[test]
    fn v1_particles_dragon_breath_power() {
        // The dragon's breath: the type id 15, then the power as a float.
        let option = ParticleOptions::Power(particle_type::DRAGON_BREATH, 1.0);
        let mut out = Vec::new();
        option.encode(&mut out).unwrap();
        assert_eq!(out, [0x0f, 0x3f, 0x80, 0x00, 0x00]);
        assert_eq!(decode_exact::<ParticleOptions>(&out).unwrap(), option);
        assert_eq!(option.type_id(), particle_type::DRAGON_BREATH);
        let half = ParticleOptions::Power(particle_type::DRAGON_BREATH, 0.5);
        let mut out = Vec::new();
        half.encode(&mut out).unwrap();
        assert_eq!(out, [0x0f, 0x3f, 0x00, 0x00, 0x00]);
        assert_eq!(decode_exact::<ParticleOptions>(&out).unwrap(), half);
    }

    #[test]
    fn m9b_particles_other_types_are_refused() {
        let mut bytes = encode_packet(&trail()).unwrap();
        // An id outside the registry cannot even be delimited.
        bytes[1] = 0xFF;
        bytes.insert(2, 0xFF);
        assert!(decode_exact::<LevelParticles>(&bytes[1..]).is_err());
    }

    /// The `/particle` option kinds round-trip with their wire fields.
    #[test]
    fn v1_particles_option_kinds() {
        for option in [
            ParticleOptions::BlockParticle {
                type_id: particle_type::FALLING_DUST,
                state: VarInt(42),
            },
            ParticleOptions::Colored {
                type_id: particle_type::FLASH,
                argb: 0xFF33_55AA,
            },
            ParticleOptions::Dust {
                color: 0x0000_FF00,
                scale: 1.5,
            },
            ParticleOptions::DustColorTransition {
                from: 0x0011_2233,
                to: 0x0044_5566,
                scale: 2.0,
            },
            ParticleOptions::Spell {
                type_id: particle_type::EFFECT,
                color: -1,
                power: 0.5,
            },
            ParticleOptions::SculkCharge(0.25),
            ParticleOptions::Shriek(VarInt(7)),
            ParticleOptions::Geyser {
                type_id: particle_type::GEYSER_PLUME,
                water_blocks: 3,
            },
            ParticleOptions::GeyserBase {
                type_id: particle_type::GEYSER_POOF,
                water_blocks: 2,
                burst_impulse_base: 0.75,
            },
            ParticleOptions::Item(crate::types::EncodedStackTemplate::bare(1, 1)),
            ParticleOptions::Simple(particle_type::FREEZING),
            ParticleOptions::Simple(0),
        ] {
            let packet = LevelParticles::single(option.clone(), 1.0, 2.0, 3.0);
            let bytes = encode_packet(&packet).unwrap();
            assert_eq!(
                decode_exact::<LevelParticles>(&bytes[1..]).unwrap(),
                packet,
                "{option:?}"
            );
        }
        // The 26.3-only simple type travels by name.
        let named = ParticleOptions::Named("minecraft:item_snowball".to_owned());
        let mut out = Vec::new();
        crate::types::with_packet_encode_version(Some(plank_data::GameVersion::V26_3), || {
            named.encode(&mut out)
        })
        .unwrap();
        let decoded =
            crate::types::with_stack_decode_version(Some(plank_data::GameVersion::V26_3), || {
                ParticleOptions::decode(&mut out.as_slice())
            })
            .unwrap();
        assert_eq!(decoded, named);
    }
}
