//! Entity packets of the play state: spawning, removal, movement, rotation, synched data,
//! attributes, animations, entity events, teleports, entity sounds, the camera, projectile power
//! and transient blocks (clientbound).

use plank_types::{BlockPos, Identifier, TextComponent, Vec3};
use uuid::Uuid;

use super::GlobalPos;
use super::block::SoundEventRef;
use super::particles::ParticleOptions;
use crate::codec::read_length;
use crate::ids::play::clientbound as cb;
use crate::types::{EncodedStack, LpVec3, VarInt, VarLong};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// Packs an angle in degrees into a byte, `Mth.packDegrees`: `floor(degrees * 256 / 360)`
/// truncated to 8 bits (computed in `f32`, like vanilla).
#[allow(clippy::cast_possible_truncation)] // saturating float-to-int, then wrapping to a byte
pub fn pack_degrees(degrees: f32) -> i8 {
    ((degrees * 256.0 / 360.0).floor() as i32) as i8
}

/// Unpacks a byte angle into degrees, `Mth.unpackDegrees`.
pub fn unpack_degrees(packed: i8) -> f32 {
    f32::from(packed) * 360.0 / 256.0
}

// =============================================================================================
// Bundles, spawning and removal
// =============================================================================================

/// `minecraft:bundle_delimiter` (empty): starts and ends a bundle of packets that the client
/// applies in the same frame (vanilla sends entity pairing data as a bundle).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::BUNDLE_DELIMITER)]
pub struct BundleDelimiter;

/// `minecraft:add_entity`: spawns an entity for the client.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::ADD_ENTITY)]
pub struct AddEntity {
    /// Entity id.
    pub entity_id: VarInt,
    /// Entity UUID.
    pub uuid: Uuid,
    /// `minecraft:entity_type` registry id (`minecraft:player` is 159 in 26.3).
    pub entity_type: VarInt,
    /// X.
    pub x: f64,
    /// Y.
    pub y: f64,
    /// Z.
    pub z: f64,
    /// Velocity in blocks per tick.
    pub velocity: LpVec3,
    /// Packed pitch (see [`pack_degrees`]).
    pub pitch: i8,
    /// Packed yaw.
    pub yaw: i8,
    /// Packed head yaw.
    pub head_yaw: i8,
    /// Type-specific data (0 for players).
    pub data: VarInt,
}

/// `minecraft:remove_entities`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::REMOVE_ENTITIES)]
pub struct RemoveEntities {
    /// Entity ids.
    pub entity_ids: Vec<VarInt>,
}

/// `minecraft:set_passengers`: the passengers of a vehicle (all of them, in order).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SET_PASSENGERS)]
pub struct SetPassengers {
    /// The vehicle's entity id.
    pub vehicle: VarInt,
    /// The passengers' entity ids.
    pub passengers: Vec<VarInt>,
}

/// `minecraft:set_entity_link`: the leash holder of an entity (`dest` 0 unleashes it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SET_ENTITY_LINK)]
pub struct SetEntityLink {
    /// The leashed entity's id.
    pub source: i32,
    /// The holder's entity id, 0 for none.
    pub dest: i32,
}

// =============================================================================================
// Movement
// =============================================================================================

/// One step of a stepped [`VecDelta`]: a delta relative to the previous step (or to the
/// client's base position for the first) and the tick offset at which it applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeltaStep {
    /// Ticks since the previous step.
    pub ticks: i32,
    /// X delta in 1/4096 blocks.
    pub xa: i16,
    /// Y delta in 1/4096 blocks.
    pub ya: i16,
    /// Z delta in 1/4096 blocks.
    pub za: i16,
}

/// A relative movement in 1/4096 blocks (`VecDelta`). The delta of an axis is
/// `round(new * 4096) - round(base * 4096)`, see [`encode_delta`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VecDelta {
    /// One delta applied at once.
    Linear {
        /// X delta.
        xa: i16,
        /// Y delta.
        ya: i16,
        /// Z delta.
        za: i16,
    },
    /// A path of steps (26.x living entities: one step with a tick offset of 2 per update).
    /// An empty path is written as a zero linear delta.
    Stepped {
        /// The steps.
        steps: Vec<DeltaStep>,
        /// Whether the client applies the first step at once (26.4; 26.3's wire has no such
        /// flag and reads false).
        start_immediately: bool,
    },
}

impl VecDelta {
    /// The zero linear delta.
    pub const ZERO: Self = Self::Linear {
        xa: 0,
        ya: 0,
        za: 0,
    };

    /// The step count written in the movement packet properties (0 for linear).
    pub fn step_count(&self) -> usize {
        match self {
            Self::Linear { .. } => 0,
            Self::Stepped { steps, .. } => steps.len(),
        }
    }

    fn encode_body(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::Stepped {
                steps,
                start_immediately,
            } if !steps.is_empty() => {
                if writes_start_immediately() {
                    start_immediately.encode(out)?;
                }
                for step in steps {
                    VarInt(step.ticks).encode(out)?;
                    step.xa.encode(out)?;
                    step.ya.encode(out)?;
                    step.za.encode(out)?;
                }
                Ok(())
            }
            Self::Stepped { .. } => Self::ZERO.encode_body(out),
            Self::Linear { xa, ya, za } => {
                xa.encode(out)?;
                ya.encode(out)?;
                za.encode(out)
            }
        }
    }

    fn decode_body(step_count: u32, input: &mut &[u8]) -> Result<Self, DecodeError> {
        if step_count == 0 {
            return Ok(Self::Linear {
                xa: i16::decode(input)?,
                ya: i16::decode(input)?,
                za: i16::decode(input)?,
            });
        }
        // Each step takes at least 7 bytes (vanilla checks this before allocating).
        let count = usize::try_from(step_count).unwrap_or(usize::MAX);
        if count > input.len() / 7 {
            return Err(DecodeError::InvalidLength(i64::from(step_count)));
        }
        let start_immediately = if reads_start_immediately() {
            bool::decode(input)?
        } else {
            false
        };
        let mut steps = Vec::with_capacity(count);
        for _ in 0..count {
            steps.push(DeltaStep {
                ticks: VarInt::decode(input)?.0,
                xa: i16::decode(input)?,
                ya: i16::decode(input)?,
                za: i16::decode(input)?,
            });
        }
        Ok(Self::Stepped {
            steps,
            start_immediately,
        })
    }

    fn properties(&self, on_ground: bool) -> Result<VarInt, EncodeError> {
        let count = match self {
            Self::Stepped { steps, .. } => steps.len(),
            Self::Linear { .. } => 0,
        };
        let count = i32::try_from(count)
            .ok()
            .filter(|&c| c <= i32::MAX >> 1)
            .ok_or(EncodeError::CollectionTooLarge(count))?;
        Ok(VarInt(i32::from(on_ground) | count << 1))
    }
}

/// `VecDeltaCodec.encode`: a coordinate in 1/4096 blocks, `Math.round(value * 4096)`.
#[allow(clippy::cast_possible_truncation)] // saturating, like Java's (long) cast
pub fn encode_delta(value: f64) -> i64 {
    (value * 4096.0 + 0.5).floor() as i64
}

/// The delta of one axis from `base` to `new`, or `None` when it does not fit in an `i16`
/// (vanilla then sends an [`EntityPositionSync`]).
pub fn axis_delta(base: f64, new: f64) -> Option<i16> {
    i16::try_from(encode_delta(new) - encode_delta(base)).ok()
}

fn decode_properties(input: &mut &[u8]) -> Result<(bool, u32), DecodeError> {
    let properties = VarInt::decode(input)?.0.cast_unsigned();
    Ok((properties & 1 != 0, properties >> 1))
}

/// `minecraft:move_entity_pos`: relative movement without rotation. The properties `VarInt`
/// packs `on_ground` in bit 0 and the step count above it.
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = cb::MOVE_ENTITY_POS)]
pub struct MoveEntityPos {
    /// Entity id.
    pub entity_id: VarInt,
    /// Movement.
    pub delta: VecDelta,
    /// Whether the entity is on the ground.
    pub on_ground: bool,
}

impl Encode for MoveEntityPos {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.entity_id.encode(out)?;
        self.delta.properties(self.on_ground)?.encode(out)?;
        self.delta.encode_body(out)
    }
}

impl Decode for MoveEntityPos {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let entity_id = VarInt::decode(input)?;
        let (on_ground, steps) = decode_properties(input)?;
        Ok(Self {
            entity_id,
            delta: VecDelta::decode_body(steps, input)?,
            on_ground,
        })
    }
}

/// `minecraft:move_entity_pos_rot`: relative movement and packed rotation.
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = cb::MOVE_ENTITY_POS_ROT)]
pub struct MoveEntityPosRot {
    /// Entity id.
    pub entity_id: VarInt,
    /// Movement.
    pub delta: VecDelta,
    /// Packed yaw.
    pub yaw: i8,
    /// Packed pitch.
    pub pitch: i8,
    /// Whether the entity is on the ground.
    pub on_ground: bool,
}

impl Encode for MoveEntityPosRot {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.entity_id.encode(out)?;
        self.delta.properties(self.on_ground)?.encode(out)?;
        self.delta.encode_body(out)?;
        self.yaw.encode(out)?;
        self.pitch.encode(out)
    }
}

impl Decode for MoveEntityPosRot {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let entity_id = VarInt::decode(input)?;
        let (on_ground, steps) = decode_properties(input)?;
        Ok(Self {
            entity_id,
            delta: VecDelta::decode_body(steps, input)?,
            yaw: i8::decode(input)?,
            pitch: i8::decode(input)?,
            on_ground,
        })
    }
}

/// `minecraft:move_entity_rot`: packed rotation only. Unlike the other movement packets,
/// `on_ground` comes before the angles.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::MOVE_ENTITY_ROT)]
pub struct MoveEntityRot {
    /// Entity id.
    pub entity_id: VarInt,
    /// Whether the entity is on the ground.
    pub on_ground: bool,
    /// Packed yaw.
    pub yaw: i8,
    /// Packed pitch.
    pub pitch: i8,
}

/// One step of a [`PositionPath::Stepped`] path (`PositionStep`).
#[derive(Debug, Clone, Copy, PartialEq, Default, Encode, Decode)]
pub struct PositionStep {
    /// Absolute position.
    pub position: Vec3,
    /// Ticks since the previous step.
    pub tick_offset: VarInt,
}

/// An absolute position path (`PositionPath`): a `VarInt` type followed by the path.
#[derive(Debug, Clone, PartialEq)]
pub enum PositionPath {
    /// Type 0: a single position.
    Linear(Vec3),
    /// Type 1: positions with tick offsets (never empty; the last one is the end position).
    Stepped {
        /// The steps.
        steps: Vec<PositionStep>,
        /// Whether the client applies the first step at once (26.4; 26.3's wire has no such
        /// flag and reads false).
        start_immediately: bool,
    },
}

impl PositionPath {
    /// The final position of the path.
    pub fn end_position(&self) -> Option<Vec3> {
        match self {
            Self::Linear(pos) => Some(*pos),
            Self::Stepped { steps, .. } => steps.last().map(|s| s.position),
        }
    }
}

impl Encode for PositionPath {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::Linear(pos) => {
                VarInt(0).encode(out)?;
                pos.encode(out)
            }
            Self::Stepped {
                steps,
                start_immediately,
            } => {
                VarInt(1).encode(out)?;
                steps.encode(out)?;
                if writes_start_immediately() {
                    start_immediately.encode(out)?;
                }
                Ok(())
            }
        }
    }
}

impl Decode for PositionPath {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            0 => Ok(Self::Linear(Vec3::decode(input)?)),
            1 => {
                let steps = Vec::<PositionStep>::decode(input)?;
                if steps.is_empty() {
                    // Vanilla's `Stepped` constructor takes the last step and throws.
                    return Err(DecodeError::InvalidLength(0));
                }
                let start_immediately = if reads_start_immediately() {
                    bool::decode(input)?
                } else {
                    false
                };
                Ok(Self::Stepped {
                    steps,
                    start_immediately,
                })
            }
            other => Err(DecodeError::InvalidValue {
                what: "position path type",
                value: other.into(),
            }),
        }
    }
}

/// `minecraft:entity_position_sync`: absolute position and exact rotation; resets the client's
/// delta base. There is no velocity field since 26.1.
#[derive(Debug, Clone, PartialEq, Packet)]
#[packet(id = cb::ENTITY_POSITION_SYNC)]
pub struct EntityPositionSync {
    /// Entity id.
    pub entity_id: VarInt,
    /// Position path.
    pub position: PositionPath,
    /// Yaw in degrees.
    pub yaw: f32,
    /// Pitch in degrees.
    pub pitch: f32,
    /// Head yaw in degrees (26.4; 26.3's wire has no such field, so it reads as 0).
    pub head_yaw: f32,
    /// Whether the entity is on the ground.
    pub on_ground: bool,
}

impl Encode for EntityPositionSync {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.entity_id.encode(out)?;
        self.position.encode(out)?;
        self.yaw.encode(out)?;
        self.pitch.encode(out)?;
        if writes_head_yaw() {
            self.head_yaw.encode(out)?;
        }
        self.on_ground.encode(out)
    }
}

impl Decode for EntityPositionSync {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let entity_id = VarInt::decode(input)?;
        let position = PositionPath::decode(input)?;
        let yaw = f32::decode(input)?;
        let pitch = f32::decode(input)?;
        let head_yaw = if reads_head_yaw() {
            f32::decode(input)?
        } else {
            0.0
        };
        Ok(Self {
            entity_id,
            position,
            yaw,
            pitch,
            head_yaw,
            on_ground: bool::decode(input)?,
        })
    }
}

/// Whether the packet being written carries the head yaw (26.4 added it).
fn writes_head_yaw() -> bool {
    crate::types::packet_encode_version()
        .is_none_or(|version| version.at_least(plank_data::GameVersion::V26_4))
}

/// Whether the packet being read carries the head yaw.
fn reads_head_yaw() -> bool {
    crate::types::stack_decode_version()
        .is_none_or(|version| version.at_least(plank_data::GameVersion::V26_4))
}

/// Whether the packet being written carries the stepped start-immediately flag (26.4
/// added it to `VecDelta.Stepped` and `PositionPath.Stepped`).
fn writes_start_immediately() -> bool {
    crate::types::packet_encode_version()
        .is_none_or(|version| version.at_least(plank_data::GameVersion::V26_4))
}

/// Whether the packet being read carries the stepped start-immediately flag.
fn reads_start_immediately() -> bool {
    crate::types::stack_decode_version()
        .is_none_or(|version| version.at_least(plank_data::GameVersion::V26_4))
}

/// `minecraft:rotate_head`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::ROTATE_HEAD)]
pub struct RotateHead {
    /// Entity id.
    pub entity_id: VarInt,
    /// Packed head yaw.
    pub head_yaw: i8,
}

// =============================================================================================
// Synched entity data
// =============================================================================================

/// Serializer ids of synched entity data in 26.3 (registration order of
/// `EntityDataSerializers`).
pub mod entity_data_serializer {
    #![allow(missing_docs)] // named after the vanilla serializers
    pub const BYTE: i32 = 0;
    pub const INT: i32 = 1;
    pub const LONG: i32 = 2;
    pub const FLOAT: i32 = 3;
    pub const STRING: i32 = 4;
    pub const COMPONENT: i32 = 5;
    pub const OPTIONAL_COMPONENT: i32 = 6;
    pub const ITEM_STACK: i32 = 7;
    pub const BOOLEAN: i32 = 8;
    pub const ROTATIONS: i32 = 9;
    pub const BLOCK_POS: i32 = 10;
    pub const OPTIONAL_BLOCK_POS: i32 = 11;
    pub const DIRECTION: i32 = 12;
    pub const OPTIONAL_LIVING_ENTITY_REFERENCE: i32 = 13;
    pub const BLOCK_STATE: i32 = 14;
    pub const OPTIONAL_BLOCK_STATE: i32 = 15;
    pub const PARTICLE: i32 = 16;
    pub const PARTICLES: i32 = 17;
    pub const VILLAGER_DATA: i32 = 18;
    pub const OPTIONAL_UNSIGNED_INT: i32 = 19;
    pub const POSE: i32 = 20;
    pub const CAT_VARIANT: i32 = 21;
    pub const CAT_SOUND_VARIANT: i32 = 22;
    pub const COW_VARIANT: i32 = 23;
    pub const COW_SOUND_VARIANT: i32 = 24;
    pub const WOLF_VARIANT: i32 = 25;
    pub const WOLF_SOUND_VARIANT: i32 = 26;
    pub const FROG_VARIANT: i32 = 27;
    pub const PIG_VARIANT: i32 = 28;
    pub const PIG_SOUND_VARIANT: i32 = 29;
    pub const CHICKEN_VARIANT: i32 = 30;
    pub const CHICKEN_SOUND_VARIANT: i32 = 31;
    pub const ZOMBIE_NAUTILUS_VARIANT: i32 = 32;
    pub const OPTIONAL_GLOBAL_POS: i32 = 33;
    pub const PAINTING_VARIANT: i32 = 34;
    pub const SNIFFER_STATE: i32 = 35;
    pub const ARMADILLO_STATE: i32 = 36;
    pub const COPPER_GOLEM_STATE: i32 = 37;
    pub const WEATHERING_COPPER_STATE: i32 = 38;
    pub const VECTOR3: i32 = 39;
    pub const QUATERNION: i32 = 40;
    pub const RESOLVABLE_PROFILE: i32 = 41;
    pub const HUMANOID_ARM: i32 = 42;
    pub const DYE_COLOR: i32 = 43;
}

/// `Pose` ids.
pub mod pose {
    #![allow(missing_docs)] // named after the vanilla poses
    pub const STANDING: i32 = 0;
    pub const FALL_FLYING: i32 = 1;
    pub const SLEEPING: i32 = 2;
    pub const SWIMMING: i32 = 3;
    pub const SPIN_ATTACK: i32 = 4;
    pub const CROUCHING: i32 = 5;
    pub const LONG_JUMPING: i32 = 6;
    pub const DYING: i32 = 7;
}

/// Synched data indices of a player entity (Entity, `LivingEntity`, `Avatar`, `Player`).
pub mod player_data {
    /// Shared flags (byte): 0x02 crouching, 0x08 sprinting, 0x10 swimming, 0x20 invisible,
    /// 0x40 glowing, 0x80 fall flying.
    pub const SHARED_FLAGS: u8 = 0;
    /// Air supply (int, default 300).
    pub const AIR_SUPPLY: u8 = 1;
    /// Custom name (optional component).
    pub const CUSTOM_NAME: u8 = 2;
    /// Pose.
    pub const POSE: u8 = 6;
    /// Health (float, default 1.0).
    pub const HEALTH: u8 = 9;
    /// The bed the player sleeps in (optional block position, default empty).
    pub const SLEEPING_POS: u8 = 14;
    /// Main hand (humanoid arm: 0 left, 1 right; default right).
    pub const MAIN_HAND: u8 = 15;
    /// Displayed skin parts (byte, default 0).
    pub const SKIN_PARTS: u8 = 16;
    /// Absorption (float).
    pub const ABSORPTION: u8 = 17;
    /// Score (int).
    pub const SCORE: u8 = 18;
    /// The left shoulder parrot's variant (optional unsigned int, M11d PR).
    pub const SHOULDER_PARROT_LEFT: u8 = 19;
    /// The right shoulder parrot's variant (optional unsigned int, M11d PR).
    pub const SHOULDER_PARROT_RIGHT: u8 = 20;
}

/// Synched data indices of an item entity (`ItemEntity`).
pub mod item_entity_data {
    /// The stack (`ITEM_STACK`).
    pub const ITEM: u8 = 8;
}

/// A synched entity data value with its serializer.
///
/// Item stacks (`ITEM_STACK`) are carried pre-encoded (see [`EncodedStack`]). Particles
/// (`PARTICLE`, `PARTICLES`) use the particle codec of [`super::particles`], so only the
/// particle types it models decode. `PAINTING_VARIANT` is modelled for registry references
/// only (an inline variant, value 0, is not); `RESOLVABLE_PROFILE` is not modelled, decoding it
/// fails.
#[derive(Debug, Clone, PartialEq)]
pub enum EntityDataValue {
    /// `BYTE`.
    Byte(u8),
    /// `INT` (`VarInt`).
    Int(i32),
    /// `LONG` (`VarLong`).
    Long(i64),
    /// `FLOAT`.
    Float(f32),
    /// `STRING`.
    String(String),
    /// `COMPONENT`.
    Component(TextComponent),
    /// `OPTIONAL_COMPONENT`.
    OptionalComponent(Option<TextComponent>),
    /// `ITEM_STACK`: an optional stack, pre-encoded.
    ItemStack(EncodedStack),
    /// `BOOLEAN`.
    Boolean(bool),
    /// `ROTATIONS`: three `f32` angles.
    Rotations([f32; 3]),
    /// `BLOCK_POS`.
    BlockPos(BlockPos),
    /// `OPTIONAL_BLOCK_POS`.
    OptionalBlockPos(Option<BlockPos>),
    /// `DIRECTION` (3D data value).
    Direction(i32),
    /// `OPTIONAL_LIVING_ENTITY_REFERENCE`: an entity UUID.
    OptionalLivingEntityReference(Option<Uuid>),
    /// `BLOCK_STATE` (global block state id).
    BlockState(i32),
    /// `OPTIONAL_BLOCK_STATE`: a block state id, `None` for air (id 0).
    OptionalBlockState(Option<i32>),
    /// `PARTICLE`: one particle with its option.
    Particle(ParticleOptions),
    /// `PARTICLES`: a list of particles (a living entity's effect particles, index 10).
    Particles(Vec<ParticleOptions>),
    /// `VILLAGER_DATA`: type and profession registry ids, level.
    VillagerData {
        /// `minecraft:villager_type` id.
        kind: i32,
        /// `minecraft:villager_profession` id.
        profession: i32,
        /// Level.
        level: i32,
    },
    /// `OPTIONAL_UNSIGNED_INT`.
    OptionalUnsignedInt(Option<u32>),
    /// `POSE` (see [`pose`]).
    Pose(i32),
    /// A registry-backed variant (`CAT_VARIANT` ..= `ZOMBIE_NAUTILUS_VARIANT`, and
    /// `PAINTING_VARIANT`, whose wire form is a holder: the plain registry id stored
    /// here is written plus one, 0 being an inline variant): the serializer id and the
    /// plain registry id.
    Variant {
        /// Serializer id (21..=32, 34).
        serializer: i32,
        /// Registry id.
        id: i32,
    },
    /// `OPTIONAL_GLOBAL_POS`.
    OptionalGlobalPos(Option<GlobalPos>),
    /// `SNIFFER_STATE`, `ARMADILLO_STATE`, `COPPER_GOLEM_STATE`, `WEATHERING_COPPER_STATE`,
    /// `HUMANOID_ARM` or `DYE_COLOR`: an enum id.
    Enum {
        /// Serializer id.
        serializer: i32,
        /// Enum id.
        id: i32,
    },
    /// `VECTOR3`.
    Vector3([f32; 3]),
    /// `QUATERNION`.
    Quaternion([f32; 4]),
}

impl EntityDataValue {
    /// A `HUMANOID_ARM` value (0 left, 1 right).
    pub const fn humanoid_arm(id: i32) -> Self {
        Self::Enum {
            serializer: entity_data_serializer::HUMANOID_ARM,
            id,
        }
    }

    /// The serializer id of this value.
    pub const fn serializer(&self) -> i32 {
        use entity_data_serializer as s;
        match self {
            Self::Byte(_) => s::BYTE,
            Self::Int(_) => s::INT,
            Self::Long(_) => s::LONG,
            Self::Float(_) => s::FLOAT,
            Self::String(_) => s::STRING,
            Self::Component(_) => s::COMPONENT,
            Self::OptionalComponent(_) => s::OPTIONAL_COMPONENT,
            Self::ItemStack(_) => s::ITEM_STACK,
            Self::Boolean(_) => s::BOOLEAN,
            Self::Rotations(_) => s::ROTATIONS,
            Self::BlockPos(_) => s::BLOCK_POS,
            Self::OptionalBlockPos(_) => s::OPTIONAL_BLOCK_POS,
            Self::Direction(_) => s::DIRECTION,
            Self::OptionalLivingEntityReference(_) => s::OPTIONAL_LIVING_ENTITY_REFERENCE,
            Self::BlockState(_) => s::BLOCK_STATE,
            Self::OptionalBlockState(_) => s::OPTIONAL_BLOCK_STATE,
            Self::Particle(_) => s::PARTICLE,
            Self::Particles(_) => s::PARTICLES,
            Self::VillagerData { .. } => s::VILLAGER_DATA,
            Self::OptionalUnsignedInt(_) => s::OPTIONAL_UNSIGNED_INT,
            Self::Pose(_) => s::POSE,
            Self::OptionalGlobalPos(_) => s::OPTIONAL_GLOBAL_POS,
            Self::Vector3(_) => s::VECTOR3,
            Self::Quaternion(_) => s::QUATERNION,
            Self::Variant { serializer, .. } | Self::Enum { serializer, .. } => *serializer,
        }
    }
}

fn is_variant_serializer(id: i32) -> bool {
    (entity_data_serializer::CAT_VARIANT..=entity_data_serializer::ZOMBIE_NAUTILUS_VARIANT)
        .contains(&id)
        || id == entity_data_serializer::PAINTING_VARIANT
}

fn is_enum_serializer(id: i32) -> bool {
    use entity_data_serializer as s;
    matches!(
        id,
        s::SNIFFER_STATE
            | s::ARMADILLO_STATE
            | s::COPPER_GOLEM_STATE
            | s::WEATHERING_COPPER_STATE
            | s::HUMANOID_ARM
            | s::DYE_COLOR
    )
}

impl Encode for EntityDataValue {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        let serializer = self.serializer();
        let valid = match self {
            Self::Variant { .. } => is_variant_serializer(serializer),
            Self::Enum { .. } => is_enum_serializer(serializer),
            _ => true,
        };
        if !valid {
            return Err(EncodeError::InvalidValue(
                "entity data serializer does not match the value kind",
            ));
        }
        VarInt(serializer).encode(out)?;
        match self {
            Self::Byte(v) => v.encode(out),
            Self::Int(v) | Self::Direction(v) | Self::BlockState(v) | Self::Pose(v) => {
                VarInt(*v).encode(out)
            }
            Self::Variant { serializer, id }
                if *serializer == entity_data_serializer::PAINTING_VARIANT =>
            {
                // A painting variant is a `holder`: `id + 1`, 0 being an inline variant.
                let raw =
                    id.checked_add(1)
                        .filter(|&raw| raw > 0)
                        .ok_or(EncodeError::InvalidValue(
                            "painting variant id out of range",
                        ))?;
                VarInt(raw).encode(out)
            }
            Self::Variant { id, .. } | Self::Enum { id, .. } => VarInt(*id).encode(out),
            Self::Long(v) => VarLong(*v).encode(out),
            Self::Float(v) => v.encode(out),
            Self::String(v) => v.encode(out),
            Self::Component(v) => v.encode(out),
            Self::OptionalComponent(v) => v.encode(out),
            Self::ItemStack(v) => v.encode(out),
            Self::Boolean(v) => v.encode(out),
            Self::Rotations(v) | Self::Vector3(v) => v.iter().try_for_each(|f| f.encode(out)),
            Self::Quaternion(v) => v.iter().try_for_each(|f| f.encode(out)),
            Self::BlockPos(v) => v.encode(out),
            Self::OptionalBlockPos(v) => v.encode(out),
            Self::OptionalLivingEntityReference(v) => v.encode(out),
            Self::OptionalBlockState(v) => VarInt(v.unwrap_or(0)).encode(out),
            Self::Particle(particle) => particle.encode(out),
            Self::Particles(particles) => {
                let count = i32::try_from(particles.len())
                    .map_err(|_| EncodeError::InvalidValue("too many particles"))?;
                VarInt(count).encode(out)?;
                particles
                    .iter()
                    .try_for_each(|particle| particle.encode(out))
            }
            Self::VillagerData {
                kind,
                profession,
                level,
            } => {
                VarInt(*kind).encode(out)?;
                VarInt(*profession).encode(out)?;
                VarInt(*level).encode(out)
            }
            Self::OptionalUnsignedInt(v) => {
                // `value.orElse(-1) + 1` as a VarInt.
                VarInt(v.map_or(0, |v| v.cast_signed().wrapping_add(1))).encode(out)
            }
            Self::OptionalGlobalPos(v) => v.encode(out),
        }
    }
}

fn floats<const N: usize>(input: &mut &[u8]) -> Result<[f32; N], DecodeError> {
    let mut values = [0.0; N];
    for value in &mut values {
        *value = f32::decode(input)?;
    }
    Ok(values)
}

impl Decode for EntityDataValue {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        use entity_data_serializer as s;
        let serializer = VarInt::decode(input)?.0;
        let varint = |input: &mut &[u8]| VarInt::decode(input).map(|v| v.0);
        Ok(match serializer {
            s::BYTE => Self::Byte(u8::decode(input)?),
            s::INT => Self::Int(varint(input)?),
            s::LONG => Self::Long(VarLong::decode(input)?.0),
            s::FLOAT => Self::Float(f32::decode(input)?),
            s::STRING => Self::String(String::decode(input)?),
            s::COMPONENT => Self::Component(TextComponent::decode(input)?),
            s::OPTIONAL_COMPONENT => Self::OptionalComponent(Option::decode(input)?),
            s::ITEM_STACK => Self::ItemStack(EncodedStack::decode(input)?),
            s::BOOLEAN => Self::Boolean(bool::decode(input)?),
            s::ROTATIONS => Self::Rotations(floats(input)?),
            s::BLOCK_POS => Self::BlockPos(BlockPos::decode(input)?),
            s::OPTIONAL_BLOCK_POS => Self::OptionalBlockPos(Option::decode(input)?),
            s::DIRECTION => Self::Direction(varint(input)?),
            s::OPTIONAL_LIVING_ENTITY_REFERENCE => {
                Self::OptionalLivingEntityReference(Option::decode(input)?)
            }
            s::BLOCK_STATE => Self::BlockState(varint(input)?),
            s::OPTIONAL_BLOCK_STATE => {
                let id = varint(input)?;
                Self::OptionalBlockState((id != 0).then_some(id))
            }
            s::PARTICLE => Self::Particle(ParticleOptions::decode(input)?),
            s::PARTICLES => {
                let count = read_length(input)?;
                let mut particles = Vec::with_capacity(count.min(64));
                for _ in 0..count {
                    particles.push(ParticleOptions::decode(input)?);
                }
                Self::Particles(particles)
            }
            s::VILLAGER_DATA => Self::VillagerData {
                kind: varint(input)?,
                profession: varint(input)?,
                level: varint(input)?,
            },
            s::OPTIONAL_UNSIGNED_INT => {
                let raw = varint(input)?;
                Self::OptionalUnsignedInt((raw != 0).then(|| raw.wrapping_sub(1).cast_unsigned()))
            }
            s::POSE => Self::Pose(varint(input)?),
            s::OPTIONAL_GLOBAL_POS => Self::OptionalGlobalPos(Option::decode(input)?),
            s::VECTOR3 => Self::Vector3(floats(input)?),
            s::QUATERNION => Self::Quaternion(floats(input)?),
            id if is_variant_serializer(id) => {
                let raw = varint(input)?;
                let value = if id == s::PAINTING_VARIANT {
                    // `holder`: `id + 1`, 0 being an inline variant (not modelled).
                    if raw <= 0 {
                        return Err(DecodeError::InvalidValue {
                            what: "painting variant holder (inline variants are not modelled)",
                            value: raw.into(),
                        });
                    }
                    raw - 1
                } else {
                    raw
                };
                Self::Variant {
                    serializer: id,
                    id: value,
                }
            }
            id if is_enum_serializer(id) => Self::Enum {
                serializer: id,
                id: varint(input)?,
            },
            other => {
                return Err(DecodeError::InvalidValue {
                    what: "entity data serializer (not modelled)",
                    value: other.into(),
                });
            }
        })
    }
}

/// One synched data item: index and value.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityDataItem {
    /// Data index (see [`player_data`]); 0xFF is reserved as the end marker.
    pub index: u8,
    /// Value.
    pub value: EntityDataValue,
}

/// End marker of a synched data list.
const DATA_END: u8 = 0xFF;

/// `minecraft:set_entity_data`: synched data values, terminated by index 0xFF.
#[derive(Debug, Clone, PartialEq, Packet)]
#[packet(id = cb::SET_ENTITY_DATA)]
pub struct SetEntityData {
    /// Entity id.
    pub entity_id: VarInt,
    /// Values in ascending index order (vanilla's order).
    pub items: Vec<EntityDataItem>,
}

impl Encode for SetEntityData {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.entity_id.encode(out)?;
        for item in &self.items {
            if item.index == DATA_END {
                return Err(EncodeError::InvalidValue(
                    "entity data index 0xFF is the end marker",
                ));
            }
            item.index.encode(out)?;
            item.value.encode(out)?;
        }
        DATA_END.encode(out)
    }
}

impl Decode for SetEntityData {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let entity_id = VarInt::decode(input)?;
        let mut items = Vec::new();
        loop {
            let index = u8::decode(input)?;
            if index == DATA_END {
                break;
            }
            items.push(EntityDataItem {
                index,
                value: EntityDataValue::decode(input)?,
            });
        }
        Ok(Self { entity_id, items })
    }
}

// =============================================================================================
// Attributes
// =============================================================================================

/// `AttributeModifier.Operation` ids.
pub mod attribute_operation {
    /// Adds the amount to the base value.
    pub const ADD_VALUE: i32 = 0;
    /// Adds `base * amount`.
    pub const ADD_MULTIPLIED_BASE: i32 = 1;
    /// Multiplies the total by `1 + amount`.
    pub const ADD_MULTIPLIED_TOTAL: i32 = 2;
}

/// An attribute modifier.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct AttributeModifier {
    /// Modifier id.
    pub id: Identifier,
    /// Amount.
    pub amount: f64,
    /// Operation (see [`attribute_operation`]).
    pub operation: VarInt,
}

/// The state of one attribute of an entity.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct AttributeSnapshot {
    /// `minecraft:attribute` registry id.
    pub attribute: VarInt,
    /// Base value.
    pub base: f64,
    /// Modifiers.
    pub modifiers: Vec<AttributeModifier>,
}

/// Maximum attributes per [`UpdateAttributes`] packet.
pub const MAX_ATTRIBUTES: usize = 128;

/// `minecraft:update_attributes`.
#[derive(Debug, Clone, PartialEq, Packet)]
#[packet(id = cb::UPDATE_ATTRIBUTES)]
pub struct UpdateAttributes {
    /// Entity id.
    pub entity_id: VarInt,
    /// Attributes (at most [`MAX_ATTRIBUTES`]), in the server's attribute map order.
    pub attributes: Vec<AttributeSnapshot>,
}

impl Encode for UpdateAttributes {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.attributes.len() > MAX_ATTRIBUTES {
            return Err(EncodeError::CollectionTooLarge(self.attributes.len()));
        }
        self.entity_id.encode(out)?;
        self.attributes.encode(out)
    }
}

impl Decode for UpdateAttributes {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let entity_id = VarInt::decode(input)?;
        let count = read_length(input)?;
        if count > MAX_ATTRIBUTES {
            return Err(DecodeError::InvalidLength(
                i64::try_from(count).unwrap_or(i64::MAX),
            ));
        }
        let mut attributes = Vec::with_capacity(count);
        for _ in 0..count {
            attributes.push(AttributeSnapshot::decode(input)?);
        }
        Ok(Self {
            entity_id,
            attributes,
        })
    }
}

// =============================================================================================
// Animations
// =============================================================================================

/// Actions of [`Animate`].
pub mod animate_action {
    /// Leave bed.
    pub const WAKE_UP: u8 = 0;
    /// Critical hit particles.
    pub const CRITICAL_HIT: u8 = 1;
    /// Magic (enchanted) critical hit particles.
    pub const MAGIC_CRITICAL_HIT: u8 = 2;
}

/// `minecraft:animate`. In 26.x it only carries the wake-up and critical-hit animations; arm
/// swings are [`SwingAnimation`].
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::ANIMATE)]
pub struct Animate {
    /// Entity id.
    pub entity_id: VarInt,
    /// Action (see [`animate_action`]).
    pub action: u8,
}

/// `InteractionHand` ids.
pub mod hand {
    /// Main hand.
    pub const MAIN_HAND: i32 = 0;
    /// Off hand.
    pub const OFF_HAND: i32 = 1;
}

/// `SwingAnimationType` ids.
pub mod swing_type {
    /// No animation.
    pub const NONE: i32 = 0;
    /// The default arm swing.
    pub const WHACK: i32 = 1;
    /// Spear stab.
    pub const STAB: i32 = 2;
}

/// `minecraft:swing_animation`: an entity swings an arm (26.x replacement of the swing actions
/// of `animate`). An empty main hand swings with type `WHACK` and duration 6.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SWING_ANIMATION)]
pub struct SwingAnimation {
    /// Entity id.
    pub entity_id: VarInt,
    /// Hand (see [`hand`]).
    pub hand: VarInt,
    /// Animation type (see [`swing_type`]).
    pub kind: VarInt,
    /// Duration in ticks.
    pub duration: VarInt,
}

// =============================================================================================
// Item entities and equipment
// =============================================================================================

/// `minecraft:set_entity_motion`: an entity's velocity.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_ENTITY_MOTION)]
pub struct SetEntityMotion {
    /// Entity id.
    pub entity_id: VarInt,
    /// Velocity in blocks per tick.
    pub velocity: LpVec3,
}

/// `minecraft:add_entity_motion` (26.4): the impulse a client-authoritative entity applies.
/// 26.3 has no such packet (its explosion knockback rides in `explode`).
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::ADD_ENTITY_MOTION)]
pub struct AddEntityMotion {
    /// Entity id.
    pub entity_id: VarInt,
    /// Impulse in blocks per tick (the low-precision vector).
    pub impulse: LpVec3,
}

/// `minecraft:take_item_entity`: an entity picked up an item entity (the client plays the
/// pickup animation; removal is a separate `remove_entities`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::TAKE_ITEM_ENTITY)]
pub struct TakeItemEntity {
    /// The item entity.
    pub item_id: VarInt,
    /// The collector.
    pub player_id: VarInt,
    /// How many items were taken.
    pub amount: VarInt,
}

/// `EquipmentSlot` ordinals, the slot ids of [`SetEquipment`].
pub mod equipment_slot {
    #![allow(missing_docs)] // named after the vanilla slots
    pub const MAINHAND: u8 = 0;
    pub const OFFHAND: u8 = 1;
    pub const FEET: u8 = 2;
    pub const LEGS: u8 = 3;
    pub const CHEST: u8 = 4;
    pub const HEAD: u8 = 5;
    pub const BODY: u8 = 6;
    pub const SADDLE: u8 = 7;
}

/// One slot of [`SetEquipment`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EquipmentEntry {
    /// Slot ordinal (see [`equipment_slot`]).
    pub slot: u8,
    /// The stack.
    pub stack: EncodedStack,
}

/// `minecraft:set_equipment`: an entity's visible equipment. Each entry is a slot byte (bit 7
/// set on every entry but the last) and an optional stack; the list is never empty.
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = cb::SET_EQUIPMENT)]
pub struct SetEquipment {
    /// Entity id.
    pub entity_id: VarInt,
    /// The changed slots, in order.
    pub entries: Vec<EquipmentEntry>,
}

impl Encode for SetEquipment {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.entries.is_empty() {
            return Err(EncodeError::InvalidValue("set_equipment without entries"));
        }
        self.entity_id.encode(out)?;
        let last = self.entries.len() - 1;
        for (i, entry) in self.entries.iter().enumerate() {
            if entry.slot > equipment_slot::SADDLE {
                return Err(EncodeError::InvalidValue("equipment slot above 7"));
            }
            let continues = if i == last { 0 } else { 0x80 };
            (entry.slot | continues).encode(out)?;
            entry.stack.encode(out)?;
        }
        Ok(())
    }
}

impl Decode for SetEquipment {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let entity_id = VarInt::decode(input)?;
        let mut entries = Vec::new();
        loop {
            let raw = u8::decode(input)?;
            let slot = raw & 0x7F;
            if slot > equipment_slot::SADDLE {
                return Err(DecodeError::InvalidValue {
                    what: "equipment slot",
                    value: slot.into(),
                });
            }
            entries.push(EquipmentEntry {
                slot,
                stack: EncodedStack::decode(input)?,
            });
            if raw & 0x80 == 0 {
                break;
            }
        }
        Ok(Self { entity_id, entries })
    }
}

impl RemoveEntities {
    /// Removes one entity.
    pub fn single(entity_id: i32) -> Self {
        Self {
            entity_ids: vec![VarInt(entity_id)],
        }
    }
}

// =============================================================================================
// Entity events, teleports, sounds and the M10 extras
// =============================================================================================

/// Entity event ids of [`EntityEvent`] (`EntityEvent`'s byte constants) that Plank sends.
pub mod entity_event {
    /// A spear's kinetic charge hit something (broadcast by the attacker).
    pub const KINETIC_HIT: i8 = 2;
    /// A living entity died (the client plays the death animation).
    pub const DEATH: i8 = 3;
    /// A player finished using an item (eating, drinking).
    pub const USE_ITEM_COMPLETE: i8 = 9;
    /// A firework rocket exploded.
    pub const FIREWORKS_EXPLODE: i8 = 17;
    /// The `reduced_debug_info` game rule turned on (to each player about itself).
    pub const REDUCED_DEBUG_INFO: i8 = 22;
    /// The `reduced_debug_info` game rule turned off.
    pub const FULL_DEBUG_INFO: i8 = 23;
    /// Permission level 0 (`PERMISSION_LEVEL_ALL`); levels 1–4 follow (25–28).
    pub const PERMISSION_LEVEL_ALL: i8 = 24;
    /// Permission level 4 (`PERMISSION_LEVEL_OWNERS`).
    pub const PERMISSION_LEVEL_OWNERS: i8 = 28;
    /// An armor stand was hit (it wobbles).
    pub const ARMORSTAND_WOBBLE: i8 = 32;
    /// A totem of undying saved the entity.
    pub const PROTECTED_FROM_DEATH: i8 = 35;
    /// The entity teleported (chorus fruit, ender pearl particles).
    pub const TELEPORT: i8 = 46;
    /// The main-hand item broke.
    pub const MAINHAND_BREAK: i8 = 47;
    /// The off-hand item broke.
    pub const OFFHAND_BREAK: i8 = 48;
    /// The helmet broke.
    pub const HEAD_BREAK: i8 = 49;
    /// The chestplate broke.
    pub const CHEST_BREAK: i8 = 50;
    /// The leggings broke.
    pub const LEGS_BREAK: i8 = 51;
    /// The boots broke.
    pub const FEET_BREAK: i8 = 52;
    /// The entity slides down a honey block.
    pub const HONEY_SLIDE: i8 = 53;
    /// The entity jumped off a honey block.
    pub const HONEY_JUMP: i8 = 54;
    /// The hands were swapped (the client swaps its own stacks).
    pub const SWAP_HANDS: i8 = 55;
    /// The death smoke when a dead entity is removed.
    pub const POOF: i8 = 60;
    /// The body armor broke.
    pub const BODY_BREAK: i8 = 65;
    /// Drowning damage hit (bubble particles).
    pub const DROWN_PARTICLES: i8 = 67;
    /// The saddle broke.
    pub const SADDLE_BREAK: i8 = 68;

    /// The event telling a player their permission level (0–4, clamped).
    pub fn permission_level(level: u8) -> i8 {
        PERMISSION_LEVEL_ALL + i8::try_from(level.min(4)).unwrap_or(4)
    }

    /// The break event of an equipment slot (an
    /// [`equipment_slot`](super::equipment_slot) ordinal), `None` for an unknown slot
    /// (`LivingEntity.entityEventForEquipmentBreak`).
    pub const fn equipment_break(slot: u8) -> Option<i8> {
        use super::equipment_slot as s;
        match slot {
            s::MAINHAND => Some(MAINHAND_BREAK),
            s::OFFHAND => Some(OFFHAND_BREAK),
            s::FEET => Some(FEET_BREAK),
            s::LEGS => Some(LEGS_BREAK),
            s::CHEST => Some(CHEST_BREAK),
            s::HEAD => Some(HEAD_BREAK),
            s::BODY => Some(BODY_BREAK),
            s::SADDLE => Some(SADDLE_BREAK),
            _ => None,
        }
    }
}

/// `minecraft:entity_event`: a status event of an entity (`ClientboundEntityEventPacket`), one
/// general type for every event of [`entity_event`]: deaths, totems, broken items, permission
/// levels and the rest.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::ENTITY_EVENT)]
pub struct EntityEvent {
    /// The entity (a plain `i32`, not a `VarInt`).
    pub entity_id: i32,
    /// The event id (see [`entity_event`]).
    pub event: i8,
}

impl EntityEvent {
    /// The event `event` of entity `entity_id`.
    pub const fn new(entity_id: i32, event: i8) -> Self {
        Self { entity_id, event }
    }
}

/// A position, a velocity and a rotation (`PositionMoveRotation`): two `Vec3` of doubles, then
/// yaw and pitch as floats.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode)]
pub struct PositionMoveRotation {
    /// The position.
    pub position: Vec3,
    /// The velocity, in blocks per tick.
    pub delta: Vec3,
    /// Yaw in degrees.
    pub yaw: f32,
    /// Pitch in degrees.
    pub pitch: f32,
}

/// `minecraft:teleport_entity`: moves an entity for the client, with relative parts
/// (`ClientboundTeleportEntityPacket`), sent to its viewers by `/tp` and other server-side
/// teleports.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::TELEPORT_ENTITY)]
pub struct TeleportEntity {
    /// Entity id.
    pub entity_id: VarInt,
    /// The values (absolute, or added to the client's for the relative parts).
    pub change: PositionMoveRotation,
    /// Relative flags as a plain `i32` (the bits of [`super::relative`]).
    pub relatives: i32,
    /// Whether the entity is on the ground.
    pub on_ground: bool,
}

/// `minecraft:move_vehicle`: the server puts a client-moved vehicle back where it was
/// (`ClientboundMoveVehiclePacket`: its position and rotation).
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::MOVE_VEHICLE)]
pub struct MoveVehicle {
    /// X.
    pub x: f64,
    /// Y.
    pub y: f64,
    /// Z.
    pub z: f64,
    /// Yaw.
    pub yaw: f32,
    /// Pitch.
    pub pitch: f32,
}

/// `minecraft:set_camera`: the client watches through an entity (its own id to return to its
/// player) (`ClientboundSetCameraPacket`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SET_CAMERA)]
pub struct SetCamera {
    /// The camera entity.
    pub camera_id: VarInt,
}

/// `minecraft:player_rotation`: a forced rotation of the receiving player
/// (`ClientboundPlayerRotationPacket`, `/rotate`).
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::PLAYER_ROTATION)]
pub struct PlayerRotation {
    /// Yaw in degrees (a delta when `relative_y`).
    pub y_rot: f32,
    /// Whether the yaw is relative to the current one.
    pub relative_y: bool,
    /// Pitch in degrees (a delta when `relative_x`).
    pub x_rot: f32,
    /// Whether the pitch is relative to the current one.
    pub relative_x: bool,
}

/// `minecraft:sound_entity`: a sound that follows an entity (`ClientboundSoundEntityPacket`),
/// used for trident throws (M10b).
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SOUND_ENTITY)]
pub struct SoundEntity {
    /// The sound.
    pub sound: SoundEventRef,
    /// The source category (a `SoundSource` ordinal, see
    /// [`sound_source`](super::block::sound_source)).
    pub source: VarInt,
    /// The entity the sound follows.
    pub entity_id: VarInt,
    /// Volume.
    pub volume: f32,
    /// Pitch.
    pub pitch: f32,
    /// Seed of the client's sound variant choice.
    pub seed: i64,
}

/// `minecraft:projectile_power`: the acceleration of a hurting projectile (fireballs, wind
/// charges) (`ClientboundProjectilePowerPacket`), bundled with its motion (M10b).
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::PROJECTILE_POWER)]
pub struct ProjectilePower {
    /// Entity id.
    pub entity_id: VarInt,
    /// Acceleration per tick along the motion (a double).
    pub acceleration_power: f64,
}

/// `minecraft:add_transient_block`: a block the client shows at a position until the real
/// block update arrives (`ClientboundAddTransientBlockPacket`), sent when a falling block lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::ADD_TRANSIENT_BLOCK)]
pub struct AddTransientBlock {
    /// The block position.
    pub pos: BlockPos,
    /// Block state id.
    pub block_state: VarInt,
}

#[cfg(test)]
mod m10_tests {
    use super::*;
    use crate::packets::play::relative;
    use crate::{decode_exact, encode_packet};
    use proptest::prelude::*;

    fn body<T: Packet + Encode>(packet: &T) -> Vec<u8> {
        let bytes = encode_packet(packet).unwrap();
        let (id, body) = crate::frame::split_packet_id(&bytes).unwrap();
        assert_eq!(id, T::ID);
        body.to_vec()
    }

    #[test]
    fn entity_event_general() {
        // A death: plain big-endian entity id, then the event byte.
        let death = EntityEvent::new(0x0102_0304, entity_event::DEATH);
        assert_eq!(encode_packet(&death).unwrap(), [35, 1, 2, 3, 4, 3]);
        // Negative and high events survive as bytes.
        for event in [i8::MIN, -1, 0, entity_event::PROTECTED_FROM_DEATH, i8::MAX] {
            let packet = EntityEvent::new(-5, event);
            assert_eq!(decode_exact::<EntityEvent>(&body(&packet)).unwrap(), packet);
        }
        // The permission levels of M6 are the same type.
        assert_eq!(entity_event::permission_level(0), 24);
        assert_eq!(entity_event::permission_level(2), 26);
        assert_eq!(
            entity_event::permission_level(9),
            entity_event::PERMISSION_LEVEL_OWNERS
        );
        assert_eq!(
            crate::packets::play::command::EntityEvent::new(1, 24),
            EntityEvent::new(1, 24)
        );
        // Equipment breaks follow the slot ordinals.
        assert_eq!(
            entity_event::equipment_break(equipment_slot::MAINHAND),
            Some(47)
        );
        assert_eq!(
            entity_event::equipment_break(equipment_slot::FEET),
            Some(52)
        );
        assert_eq!(
            entity_event::equipment_break(equipment_slot::HEAD),
            Some(49)
        );
        assert_eq!(
            entity_event::equipment_break(equipment_slot::BODY),
            Some(65)
        );
        assert_eq!(
            entity_event::equipment_break(equipment_slot::SADDLE),
            Some(68)
        );
        assert_eq!(entity_event::equipment_break(8), None);
    }

    #[test]
    fn entity_position_sync_carries_the_head_yaw_only_in_26_4() {
        use plank_data::GameVersion;

        use crate::types::{with_packet_encode_version, with_stack_decode_version};

        let packet = EntityPositionSync {
            entity_id: VarInt(1),
            position: PositionPath::Linear(Vec3::new(1.0, 2.0, 3.0)),
            yaw: 4.0,
            pitch: 5.0,
            head_yaw: 6.0,
            on_ground: true,
        };
        let mut canonical = Vec::new();
        packet.encode(&mut canonical).unwrap();
        let mut older = Vec::new();
        with_packet_encode_version(Some(GameVersion::V26_3), || packet.encode(&mut older)).unwrap();
        // 26.4 writes the head yaw between the pitch and the ground flag.
        assert_eq!(canonical.len(), older.len() + 4);
        let decoded = EntityPositionSync::decode(&mut canonical.as_slice()).unwrap();
        assert_eq!(decoded.head_yaw, 6.0);
        let decoded = with_stack_decode_version(Some(GameVersion::V26_3), || {
            EntityPositionSync::decode(&mut older.as_slice())
        })
        .unwrap();
        assert_eq!(decoded.head_yaw, 0.0);
    }

    #[test]
    fn m10_teleport_entity_layout() {
        let packet = TeleportEntity {
            entity_id: VarInt(9),
            change: PositionMoveRotation {
                position: Vec3::new(1.5, -60.0, 2.5),
                delta: Vec3::ZERO,
                yaw: 90.0,
                pitch: 0.0,
            },
            relatives: relative::DELTA_X | relative::DELTA_Y | relative::DELTA_Z,
            on_ground: true,
        };
        // Packet id 129 takes two bytes.
        assert_eq!(encode_packet(&packet).unwrap()[..2], [0x81, 0x01]);
        let bytes = body(&packet);
        assert_eq!(bytes[0], 9);
        assert_eq!(bytes[1..9], 1.5f64.to_be_bytes());
        assert_eq!(bytes[25..49], [0; 24]);
        assert_eq!(bytes[49..53], 90.0f32.to_be_bytes());
        assert_eq!(bytes[57..61], [0, 0, 0, 0xE0]);
        assert_eq!(bytes[61..], [1]);
        assert_eq!(decode_exact::<TeleportEntity>(&bytes).unwrap(), packet);
    }

    #[test]
    fn m10_small_entity_packets_layout() {
        assert_eq!(
            encode_packet(&SetCamera {
                camera_id: VarInt(5)
            })
            .unwrap(),
            [96, 5]
        );
        let power = ProjectilePower {
            entity_id: VarInt(5),
            acceleration_power: 0.1,
        };
        let bytes = encode_packet(&power).unwrap();
        // Packet id 139 is the two-byte VarInt 0x8B 0x01.
        assert_eq!(bytes[..2], [0x8B, 0x01]);
        assert_eq!(bytes[2], 5);
        assert_eq!(bytes[3..], 0.1f64.to_be_bytes());
        let transient = AddTransientBlock {
            pos: BlockPos::new(1, -60, 2),
            block_state: VarInt(118),
        };
        let bytes = encode_packet(&transient).unwrap();
        assert_eq!(bytes[0], 38);
        assert_eq!(bytes[1..9], BlockPos::new(1, -60, 2).pack().to_be_bytes());
        assert_eq!(bytes[9], 118);
        let sound = SoundEntity {
            sound: SoundEventRef::Registry(1500),
            source: VarInt(7),
            entity_id: VarInt(5),
            volume: 1.0,
            pitch: 1.0,
            seed: -2,
        };
        let bytes = body(&sound);
        // Holder id + 1 = 1501 (two bytes), the source, the entity, two floats and the seed.
        assert_eq!(bytes[..4], [0xDD, 0x0B, 7, 5]);
        assert_eq!(bytes.len(), 4 + 8 + 8);
        assert_eq!(bytes[12..], (-2i64).to_be_bytes());
        assert_eq!(decode_exact::<SoundEntity>(&bytes).unwrap(), sound);
        assert_eq!(encode_packet(&sound).unwrap()[0], 119);
    }

    proptest! {
        #[test]
        fn m10_entity_packets_round_trip(
            id in any::<i32>(),
            event in any::<i8>(),
            pos in (-3.0e7f64..3.0e7, -64.0f64..320.0, -3.0e7f64..3.0e7),
            delta in (-10.0f64..10.0, -10.0f64..10.0, -10.0f64..10.0),
            yaw in -180.0f32..180.0,
            pitch in -90.0f32..90.0,
            relatives in 0..512i32,
            on_ground in any::<bool>(),
            sound in 0..2000i32,
            source in 0..10i32,
            seed in any::<i64>(),
            power in 0.0f64..1.0,
            volume in 0.0f32..4.0,
            block in (-3_000_000i32..3_000_000, -64i32..320, -3_000_000i32..3_000_000),
            state in 0..30_000i32,
        ) {
            let packet = EntityEvent::new(id, event);
            prop_assert_eq!(decode_exact::<EntityEvent>(&body(&packet)).unwrap(), packet);
            let packet = TeleportEntity {
                entity_id: VarInt(id),
                change: PositionMoveRotation {
                    position: Vec3::new(pos.0, pos.1, pos.2),
                    delta: Vec3::new(delta.0, delta.1, delta.2),
                    yaw,
                    pitch,
                },
                relatives,
                on_ground,
            };
            prop_assert_eq!(decode_exact::<TeleportEntity>(&body(&packet)).unwrap(), packet);
            let packet = SetCamera { camera_id: VarInt(id) };
            prop_assert_eq!(decode_exact::<SetCamera>(&body(&packet)).unwrap(), packet);
            let packet = SoundEntity {
                sound: SoundEventRef::Registry(sound),
                source: VarInt(source),
                entity_id: VarInt(id),
                volume,
                pitch: 1.0,
                seed,
            };
            prop_assert_eq!(decode_exact::<SoundEntity>(&body(&packet)).unwrap(), packet);
            let packet = ProjectilePower { entity_id: VarInt(id), acceleration_power: power };
            prop_assert_eq!(decode_exact::<ProjectilePower>(&body(&packet)).unwrap(), packet);
            let packet = AddTransientBlock {
                pos: BlockPos::new(block.0, block.1, block.2),
                block_state: VarInt(state),
            };
            prop_assert_eq!(decode_exact::<AddTransientBlock>(&body(&packet)).unwrap(), packet);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn m11d_move_vehicle_round_trips() {
        let packet = super::MoveVehicle {
            x: 1.5,
            y: 64.0,
            z: -2.5,
            yaw: 90.0,
            pitch: -10.0,
        };
        let bytes = crate::encode_packet(&packet).unwrap();
        assert_eq!(bytes[0], u8::try_from(super::cb::MOVE_VEHICLE).unwrap());
        assert_eq!(
            crate::decode_exact::<super::MoveVehicle>(&bytes[1..]).unwrap(),
            packet
        );
    }

    use super::*;
    use crate::decode_exact;
    use proptest::prelude::*;

    fn enc<T: Encode>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.encode(&mut out).unwrap();
        out
    }

    #[test]
    fn degrees_pack_like_vanilla() {
        assert_eq!(pack_degrees(0.0), 0);
        assert_eq!(pack_degrees(90.0), 64);
        assert_eq!(pack_degrees(180.0), -128);
        assert_eq!(pack_degrees(-90.0), -64);
        assert_eq!(pack_degrees(359.0), -1);
        assert_eq!(pack_degrees(1.0), 0);
        assert_eq!(pack_degrees(-1.0), -1);
        assert_eq!(pack_degrees(f32::NAN), 0);
        assert!((unpack_degrees(64) - 90.0).abs() < f32::EPSILON);
    }

    #[test]
    fn deltas_round_like_vanilla() {
        assert_eq!(encode_delta(0.3), 1229);
        assert_eq!(axis_delta(8.5, 8.8), Some(1229));
        assert_eq!(axis_delta(0.0, 8.0), None);
        assert_eq!(axis_delta(0.0, -8.0), Some(-32768));
    }

    #[test]
    fn stepped_move_layout() {
        // `10 03 02 04cd 0000 0000` from the capture: on ground, one step of 2 ticks.
        let packet = MoveEntityPos {
            entity_id: VarInt(0x10),
            delta: VecDelta::Stepped {
                steps: vec![DeltaStep {
                    ticks: 2,
                    xa: 1229,
                    ya: 0,
                    za: 0,
                }],
                start_immediately: false,
            },
            on_ground: true,
        };
        // The capture is 26.3's form: no start-immediately flag.
        assert_eq!(
            crate::types::with_packet_encode_version(Some(plank_data::GameVersion::V26_3), || enc(
                &packet
            )),
            [0x10, 3, 2, 0x04, 0xcd, 0, 0, 0, 0]
        );
        // 26.4 writes the flag after the properties.
        assert_eq!(enc(&packet), [0x10, 3, 0, 2, 0x04, 0xcd, 0, 0, 0, 0]);
        // Linear: properties 0/1 and six bytes.
        let linear = MoveEntityPos {
            entity_id: VarInt(1),
            delta: VecDelta::Linear {
                xa: -1,
                ya: 2,
                za: 3,
            },
            on_ground: false,
        };
        assert_eq!(enc(&linear), [1, 0, 0xff, 0xff, 0, 2, 0, 3]);
        // An empty path is written as a zero linear delta.
        let empty = MoveEntityPos {
            delta: VecDelta::Stepped {
                steps: Vec::new(),
                start_immediately: false,
            },
            ..linear
        };
        assert_eq!(enc(&empty), [1, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn rot_has_on_ground_first() {
        let packet = MoveEntityRot {
            entity_id: VarInt(5),
            on_ground: true,
            yaw: 64,
            pitch: -2,
        };
        assert_eq!(enc(&packet), [5, 1, 64, 0xfe]);
    }

    #[test]
    fn forged_step_counts_are_rejected() {
        // Claims 100 steps with 7 bytes left.
        let bytes = [1, 200, 1, 2, 0, 0, 0, 0, 0, 0];
        assert!(decode_exact::<MoveEntityPos>(&bytes).is_err());
    }

    #[test]
    fn empty_stepped_path_is_rejected() {
        let mut bytes = vec![7, 1, 0];
        bytes.extend_from_slice(&[0; 9]);
        assert!(decode_exact::<EntityPositionSync>(&bytes).is_err());
    }

    #[test]
    fn lp_vec3_layout() {
        assert_eq!(enc(&LpVec3::ZERO), [0]);
        assert_eq!(enc(&LpVec3(Vec3::new(1e-6, 0.0, 0.0))), [0]);
        // Scale 5 is "partial": markers 1 | 4 and a VarInt 1 with the high scale bits.
        let bytes = enc(&LpVec3(Vec3::new(4.5, 0.0, -4.5)));
        assert_eq!(bytes.len(), 7);
        assert_eq!(bytes[0] & 7, 5);
        assert_eq!(bytes[6], 1);
        let decoded = decode_exact::<LpVec3>(&bytes).unwrap();
        assert!((decoded.0.x - 4.5).abs() < 1e-3 && (decoded.0.z + 4.5).abs() < 1e-3);
    }

    #[test]
    fn entity_data_rejects_unmodelled_serializers() {
        // Index 8, PARTICLE with a type id outside the registry (999 as a VarInt).
        assert!(decode_exact::<SetEntityData>(&[1, 8, 16, 0xE7, 0x07, 0xff]).is_err());
        // Index 9, PAINTING_VARIANT (wire holder: registry id plus one) decodes (M10 W4).
        assert!(decode_exact::<SetEntityData>(&[1, 9, 34, 25, 0xff]).is_ok());
        let bad = SetEntityData {
            entity_id: VarInt(1),
            items: vec![EntityDataItem {
                index: 0,
                value: EntityDataValue::Enum {
                    serializer: entity_data_serializer::BYTE,
                    id: 0,
                },
            }],
        };
        assert!(bad.encode(&mut Vec::new()).is_err());
    }

    #[test]
    fn painting_variant_is_a_holder_id_plus_one() {
        let value = EntityDataValue::Variant {
            serializer: entity_data_serializer::PAINTING_VARIANT,
            id: 24,
        };
        let mut out = Vec::new();
        value.encode(&mut out).unwrap();
        assert_eq!(out, [34, 25]);
        assert_eq!(decode_exact::<EntityDataValue>(&[34, 25]).unwrap(), value);
        // 0 is an inline variant, which Plank does not model.
        assert!(decode_exact::<EntityDataValue>(&[34, 0]).is_err());
        // Other variant serializers stay raw registry ids.
        let cat = EntityDataValue::Variant {
            serializer: entity_data_serializer::CAT_VARIANT,
            id: 3,
        };
        let mut out = Vec::new();
        cat.encode(&mut out).unwrap();
        assert_eq!(out, [21, 3]);
        assert_eq!(decode_exact::<EntityDataValue>(&[21, 3]).unwrap(), cat);
    }

    #[test]
    fn update_attributes_limit() {
        let snapshot = AttributeSnapshot {
            attribute: VarInt(1),
            base: 1.0,
            modifiers: vec![AttributeModifier {
                id: Identifier::minecraft("sprinting").unwrap(),
                amount: 0.3,
                operation: VarInt(attribute_operation::ADD_MULTIPLIED_TOTAL),
            }],
        };
        let ok = UpdateAttributes {
            entity_id: VarInt(3),
            attributes: vec![snapshot.clone(); MAX_ATTRIBUTES],
        };
        assert_eq!(decode_exact::<UpdateAttributes>(&enc(&ok)).unwrap(), ok);
        let too_many = UpdateAttributes {
            entity_id: VarInt(3),
            attributes: vec![snapshot; MAX_ATTRIBUTES + 1],
        };
        assert!(too_many.encode(&mut Vec::new()).is_err());
    }

    fn hex(text: &str) -> Vec<u8> {
        let digits: String = text.split_whitespace().collect();
        (0..digits.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&digits[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn effect_particles_serializer_17_round_trip() {
        // S10: one instant-health particle at index 10 (raw `0a 11 01 1c fff82423`).
        let body = hex("05 0a 11 01 1c fff82423 ff");
        let packet = decode_exact::<SetEntityData>(&body).unwrap();
        assert_eq!(
            packet.items,
            [EntityDataItem {
                index: 10,
                value: EntityDataValue::Particles(vec![ParticleOptions::EntityEffect(0xFFF8_2423)]),
            }]
        );
        assert_eq!(enc(&packet), body);
        // S21, after the totem (victim id 2): health 1, three effect particles (regeneration,
        // absorption, fire resistance), ambience false, absorption 8.
        let body = hex(
            "02 09 03 3f800000 0a 11 03 1cffcd5cab 1cff2552a5 1cffff9900 0b 08 00 11 03 41000000 ff",
        );
        let packet = decode_exact::<SetEntityData>(&body).unwrap();
        let values: Vec<_> = packet.items.iter().map(|i| (i.index, &i.value)).collect();
        assert_eq!(values[0], (9, &EntityDataValue::Float(1.0)));
        assert_eq!(
            values[1],
            (
                10,
                &EntityDataValue::Particles(vec![
                    ParticleOptions::EntityEffect(0xFFCD_5CAB),
                    ParticleOptions::EntityEffect(0xFF25_52A5),
                    ParticleOptions::EntityEffect(0xFFFF_9900),
                ])
            )
        );
        assert_eq!(values[2], (11, &EntityDataValue::Boolean(false)));
        assert_eq!(values[3], (17, &EntityDataValue::Float(8.0)));
        assert_eq!(enc(&packet), body);
        // The respawn's empty list, and one PARTICLE value (serializer 16).
        let empty = hex("02 0a 11 00 ff");
        let packet = decode_exact::<SetEntityData>(&empty).unwrap();
        assert_eq!(
            packet.items[0].value,
            EntityDataValue::Particles(Vec::new())
        );
        assert_eq!(enc(&packet), empty);
        let one = EntityDataValue::Particle(ParticleOptions::Simple(
            super::super::particles::particle_type::ITEM_COBWEB,
        ));
        let bytes = enc(&one);
        assert_eq!(bytes, [16, 64]);
        assert_eq!(decode_exact::<EntityDataValue>(&bytes).unwrap(), one);
    }

    #[test]
    fn item_entity_data_carries_an_encoded_stack() {
        let packet = SetEntityData {
            entity_id: VarInt(12),
            items: vec![EntityDataItem {
                index: item_entity_data::ITEM,
                value: EntityDataValue::ItemStack(EncodedStack::bare(1, 64)),
            }],
        };
        let bytes = enc(&packet);
        assert_eq!(bytes, [12, 8, 7, 64, 1, 0, 0, 0xff]);
        assert_eq!(decode_exact::<SetEntityData>(&bytes).unwrap(), packet);
        // The empty stack is one zero byte.
        let empty = decode_exact::<SetEntityData>(&[12, 8, 7, 0, 0xff]).unwrap();
        assert_eq!(
            empty.items[0].value,
            EntityDataValue::ItemStack(EncodedStack::EMPTY)
        );
    }

    #[test]
    fn set_equipment_layout() {
        let packet = SetEquipment {
            entity_id: VarInt(3),
            entries: vec![
                EquipmentEntry {
                    slot: equipment_slot::MAINHAND,
                    stack: EncodedStack::bare(5, 1),
                },
                EquipmentEntry {
                    slot: equipment_slot::HEAD,
                    stack: EncodedStack::EMPTY,
                },
            ],
        };
        let bytes = enc(&packet);
        assert_eq!(bytes, [3, 0x80, 1, 5, 0, 0, 5, 0]);
        assert_eq!(decode_exact::<SetEquipment>(&bytes).unwrap(), packet);
        let empty = SetEquipment {
            entity_id: VarInt(3),
            entries: Vec::new(),
        };
        assert!(empty.encode(&mut Vec::new()).is_err());
        // Slot 8 does not exist.
        assert!(decode_exact::<SetEquipment>(&[3, 8, 0]).is_err());
    }

    #[test]
    fn item_entity_packets_layout() {
        let take = TakeItemEntity {
            item_id: VarInt(10),
            player_id: VarInt(1),
            amount: VarInt(64),
        };
        assert_eq!(enc(&take), [10, 1, 64]);
        assert_eq!(decode_exact::<TakeItemEntity>(&enc(&take)).unwrap(), take);
        let motion = SetEntityMotion {
            entity_id: VarInt(10),
            velocity: LpVec3::ZERO,
        };
        assert_eq!(enc(&motion), [10, 0]);
        assert_eq!(
            decode_exact::<SetEntityMotion>(&enc(&motion)).unwrap(),
            motion
        );
        let moving = SetEntityMotion {
            entity_id: VarInt(10),
            velocity: LpVec3(Vec3::new(0.1, 0.2, -0.1)),
        };
        assert_eq!(enc(&moving).len(), 7);
    }

    fn arb_delta() -> impl Strategy<Value = VecDelta> {
        prop_oneof![
            (any::<i16>(), any::<i16>(), any::<i16>()).prop_map(|(xa, ya, za)| VecDelta::Linear {
                xa,
                ya,
                za
            }),
            proptest::collection::vec(
                (0..100i32, any::<i16>(), any::<i16>(), any::<i16>())
                    .prop_map(|(ticks, xa, ya, za)| DeltaStep { ticks, xa, ya, za }),
                1..5
            )
            .prop_map(|steps| VecDelta::Stepped {
                steps,
                start_immediately: false,
            }),
        ]
    }

    fn arb_value() -> impl Strategy<Value = EntityDataValue> {
        use EntityDataValue as V;
        prop_oneof![
            any::<u8>().prop_map(V::Byte),
            any::<i32>().prop_map(V::Int),
            any::<i64>().prop_map(V::Long),
            any::<f32>()
                .prop_filter("NaN != NaN", |f| !f.is_nan())
                .prop_map(V::Float),
            "\\PC{0,16}".prop_map(V::String),
            "[a-z]{0,8}".prop_map(|s| V::Component(TextComponent::text(s))),
            proptest::option::of("[a-z]{0,8}")
                .prop_map(|s| V::OptionalComponent(s.map(TextComponent::text))),
            (0..1700i32, -1..100i32)
                .prop_map(|(item, count)| V::ItemStack(EncodedStack::bare(item, count))),
            any::<bool>().prop_map(V::Boolean),
            (-1000.0f32..1000.0, -1000.0f32..1000.0, -1000.0f32..1000.0)
                .prop_map(|(a, b, c)| V::Rotations([a, b, c])),
            (-1000i32..1000, -64i32..320, -1000i32..1000)
                .prop_map(|(x, y, z)| V::BlockPos(BlockPos::new(x, y, z))),
            proptest::option::of((-1000i32..1000, -64i32..320, -1000i32..1000))
                .prop_map(|p| V::OptionalBlockPos(p.map(|(x, y, z)| BlockPos::new(x, y, z)))),
            (0..6i32).prop_map(V::Direction),
            proptest::option::of(any::<u128>())
                .prop_map(|u| V::OptionalLivingEntityReference(u.map(Uuid::from_u128))),
            any::<i32>().prop_map(V::BlockState),
            proptest::option::of(1..30_000i32).prop_map(V::OptionalBlockState),
            (any::<i32>(), any::<i32>(), any::<i32>()).prop_map(|(kind, profession, level)| {
                V::VillagerData {
                    kind,
                    profession,
                    level,
                }
            }),
            proptest::option::of(0..i32::MAX.cast_unsigned()).prop_map(V::OptionalUnsignedInt),
            (0..18i32).prop_map(V::Pose),
            (21..=32i32, any::<i32>()).prop_map(|(serializer, id)| V::Variant { serializer, id }),
            proptest::option::of((-1000i32..1000, -64i32..320)).prop_map(|p| {
                V::OptionalGlobalPos(p.map(|(x, y)| GlobalPos {
                    dimension: Identifier::minecraft("overworld").unwrap(),
                    pos: BlockPos::new(x, y, -x),
                }))
            }),
            (
                prop_oneof![Just(35), Just(36), Just(37), Just(38), Just(42), Just(43)],
                0..16i32
            )
                .prop_map(|(serializer, id)| V::Enum { serializer, id }),
            (-10.0f32..10.0, -10.0f32..10.0, -10.0f32..10.0)
                .prop_map(|(a, b, c)| V::Vector3([a, b, c])),
            (-1.0f32..1.0, -1.0f32..1.0, -1.0f32..1.0, -1.0f32..1.0)
                .prop_map(|(a, b, c, d)| V::Quaternion([a, b, c, d])),
        ]
    }

    proptest! {
        #[test]
        fn move_packets_round_trip(
            id in any::<i32>(),
            delta in arb_delta(),
            yaw in any::<i8>(),
            pitch in any::<i8>(),
            on_ground in any::<bool>(),
        ) {
            let pos = MoveEntityPos { entity_id: VarInt(id), delta: delta.clone(), on_ground };
            prop_assert_eq!(decode_exact::<MoveEntityPos>(&enc(&pos)).unwrap(), pos);
            let pos_rot = MoveEntityPosRot { entity_id: VarInt(id), delta, yaw, pitch, on_ground };
            prop_assert_eq!(decode_exact::<MoveEntityPosRot>(&enc(&pos_rot)).unwrap(), pos_rot);
            let rot = MoveEntityRot { entity_id: VarInt(id), on_ground, yaw, pitch };
            prop_assert_eq!(decode_exact::<MoveEntityRot>(&enc(&rot)).unwrap(), rot);
        }

        #[test]
        fn position_sync_round_trip(
            linear in any::<bool>(),
            coords in proptest::collection::vec((-3.0e7f64..3.0e7, -64.0f64..320.0, -3.0e7f64..3.0e7, 0..10i32), 1..4),
            yaw in -180.0f32..180.0,
            pitch in -90.0f32..90.0,
            on_ground in any::<bool>(),
        ) {
            let position = if linear {
                let (x, y, z, _) = coords[0];
                PositionPath::Linear(Vec3::new(x, y, z))
            } else {
                PositionPath::Stepped {
                    start_immediately: false,
                    steps: coords
                        .iter()
                        .map(|&(x, y, z, t)| PositionStep {
                            position: Vec3::new(x, y, z),
                            tick_offset: VarInt(t),
                        })
                        .collect(),
                }
            };
            let packet = EntityPositionSync { entity_id: VarInt(9), position, yaw, pitch, head_yaw: 0.0, on_ground };
            prop_assert_eq!(decode_exact::<EntityPositionSync>(&enc(&packet)).unwrap(), packet);
        }

        #[test]
        fn lp_vec3_is_stable_after_one_quantization(
            x in -100.0f64..100.0,
            y in -100.0f64..100.0,
            z in -100.0f64..100.0,
        ) {
            // Away from the degenerate cases (components barely above the zero threshold or a
            // whole scale step), decoding and re-encoding gives the same bytes.
            prop_assume!(x.abs().max(y.abs()).max(z.abs()) > 0.01);
            let bytes = enc(&LpVec3(Vec3::new(x, y, z)));
            let decoded = decode_exact::<LpVec3>(&bytes).unwrap();
            let scale = x.abs().max(y.abs()).max(z.abs()).ceil();
            prop_assert!((decoded.0.x - x).abs() <= scale * 1e-4 + 1e-12);
            let max = decoded.0.x.abs().max(decoded.0.y.abs()).max(decoded.0.z.abs());
            prop_assume!((max.ceil() - scale).abs() < 0.5);
            prop_assert_eq!(enc(&decoded), bytes);
        }

        #[test]
        fn entity_data_round_trip(
            values in proptest::collection::vec((0u8..0xFF, arb_value()), 0..6),
        ) {
            let packet = SetEntityData {
                entity_id: VarInt(77),
                items: values
                    .into_iter()
                    .map(|(index, value)| EntityDataItem { index, value })
                    .collect(),
            };
            let bytes = enc(&packet);
            prop_assert_eq!(decode_exact::<SetEntityData>(&bytes).unwrap(), packet);
        }

        #[test]
        fn add_entity_round_trip(
            id in any::<i32>(),
            uuid in any::<u128>(),
            kind in 0..200i32,
            x in -3.0e7f64..3.0e7,
            y in -64.0f64..320.0,
            angles in any::<(i8, i8, i8)>(),
            data in any::<i32>(),
        ) {
            let packet = AddEntity {
                entity_id: VarInt(id),
                uuid: Uuid::from_u128(uuid),
                entity_type: VarInt(kind),
                x,
                y,
                z: -x,
                velocity: LpVec3::ZERO,
                pitch: angles.0,
                yaw: angles.1,
                head_yaw: angles.2,
                data: VarInt(data),
            };
            prop_assert_eq!(decode_exact::<AddEntity>(&enc(&packet)).unwrap(), packet);
        }
    }
}
