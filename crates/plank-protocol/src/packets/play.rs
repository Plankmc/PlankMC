//! `play` state: the packets needed to join a world, stay connected, move around, see other
//! players, chat, edit blocks, use inventories and craft.
//!
//! Entity packets live in [`entity`], chat packets in [`chat`], commands in [`command`],
//! titles and the play-state transfer in [`title`], the locator bar in [`waypoint`], block
//! interaction in [`block`], the boss bar in [`boss`], inventories and menus in [`inventory`],
//! recipes in [`recipe`], light updates in [`light`], debug subscriptions in [`debug`],
//! server-sent particles in
//! [`particles`], living players (health, damage, effects, respawn) in [`living`], combat input
//! in [`combat`] and explosions in [`explosion`]; all of them are re-exported here.

use plank_types::{BlockPos, GameProfile, Identifier, TextComponent};
use uuid::Uuid;

use crate::codec::read_length;
use crate::game_rule_wire::{MAX_ENTRIES, MAX_VALUE_CHARS};
use crate::ids::play::{clientbound as cb, serverbound as sb};
use crate::packets::configuration::ClientInformation;
use crate::packets::serverbound_enum;
use crate::types::{
    BitSet, BoundedByteArray, BoundedRawBytes, BoundedString, ByteArray, Nbt, RawBytes, VarInt,
    VarLong, read_profile_name_and_properties, write_profile_name_and_properties,
};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

pub mod advancement;
pub mod block;
pub mod boss;
pub mod chat;
pub mod combat;
pub mod command;
pub mod debug;
pub mod dialog;
pub mod entity;
pub mod explosion;
pub mod inventory;
pub mod light;
pub mod living;
pub mod map;
pub mod particles;
pub mod recipe;
pub mod scoreboard;
pub mod title;
pub mod waypoint;

pub use advancement::{
    AdvancementProgress, AdvancementUpdate, AwardStats, CriterionEntry, CriterionProgress,
    DisplayInfo, PositionedAdvancement, ProgressEntry, SeenAdvancements, SeenAdvancementsAction,
    SelectAdvancementsTab, StatValue, UpdateAdvancements,
};
pub use block::{
    BlockChangedAck, BlockDestruction, BlockEntityData, BlockEvent, BlockUpdate, ChunkBiomeData,
    ChunksBiomes, CommandBlockMode, InteractionHand, JigsawGenerate, JigsawJoint, LevelEvent,
    OpenBook, OpenSignEditor, PlayerAction, PlayerActionKind, SectionBlockChange,
    SectionBlocksUpdate, SetCommandBlock, SetCommandMinecart, SetJigsawBlock, SetStructureBlock,
    SignSide, SignUpdate, Sound, SoundEventRef, StopSound, StructureMirror, StructureModeKind,
    StructureRotation, StructureUpdateType, UseItem, UseItemOn,
};

pub use boss::{BossBarColor, BossBarOverlay, BossEvent, BossEventOperation};
pub use chat::{
    ArgumentSignature, ArgumentSignatures, Chat, ChatAck, ChatCommandSigned, ChatSessionUpdate,
    ChatTypeBound, DisguisedChat, FilterMask, LastSeenUpdate, MessageSignature, PackedSignature,
    PlayerChat, ProfilePublicKeyData, RemoteChatSessionData, SignedMessageBody,
};
pub use combat::{Attack, Interact, SpectatorAction};
pub use command::{
    ArgumentParser, ChatCommand, CommandNode, CommandNodeKind, CommandSuggestion,
    CommandSuggestions, Commands, SuggestionEntry,
};
pub use debug::{
    DebugEvent, DebugEventValue, DebugSubscriptionRequest, MAX_DEBUG_SUBSCRIPTIONS,
    debug_subscription,
};
pub use dialog::{ClearDialog, CustomClickAction, DialogHolder, ShowDialog};
pub use entity::{
    AddEntity, AddEntityMotion, AddTransientBlock, Animate, AttributeModifier, AttributeSnapshot,
    BundleDelimiter, DeltaStep, EntityDataItem, EntityDataValue, EntityEvent, EntityPositionSync,
    EquipmentEntry, MoveEntityPos, MoveEntityPosRot, MoveEntityRot, PlayerRotation,
    PositionMoveRotation, PositionPath, PositionStep, ProjectilePower, RemoveEntities, RotateHead,
    SetCamera, SetEntityData, SetEntityLink, SetEntityMotion, SetEquipment, SetPassengers,
    SoundEntity, SwingAnimation, TakeItemEntity, TeleportEntity, UpdateAttributes, VecDelta,
    entity_event, pack_degrees, unpack_degrees,
};
pub use explosion::{Explode, ExplosionParticleInfo, WeightedExplosionParticle};
pub use inventory::{
    BundleItemSelected, ChangedSlot, ClickType, ContainerButtonClick, ContainerClick,
    ContainerClose, ContainerSetContent, ContainerSetData, ContainerSetSlot,
    ContainerSlotStateChanged, EditBook, MAX_BOOK_PAGE_CHARS, MAX_BOOK_PAGES, MAX_BOOK_TITLE_CHARS,
    MerchantOffer, MerchantOffers, MountScreenOpen, OpenScreen, PickItemFromBlock,
    PickItemFromEntity, RenameItem, SelectTrade, ServerboundContainerClose, SetBeacon,
    SetCarriedItem, SetCreativeModeSlot, SetCursorItem, SetPlayerInventory,
};
pub use light::LightUpdate;
pub use living::{
    ClientCommand, ClientCommandAction, Cooldown, DamageEvent, HurtAnimation, PlayerCombatEnd,
    PlayerCombatEnter, PlayerCombatKill, RemoveMobEffect, Respawn, SetExperience, SetHealth,
    UpdateMobEffect,
};
pub use map::{MapDecoration, MapItemData, MapPatch};
pub use particles::{LevelParticles, ParticleOptions, TrailParticle, VibrationParticle};
pub use recipe::{
    OptionalVarInt, PlaceGhostRecipe, PlaceRecipe, PropertySet, RecipeBookAdd, RecipeBookAddEntry,
    RecipeBookChangeSettings, RecipeBookRemove, RecipeBookSeenRecipe, RecipeBookSettings,
    RecipeBookType, RecipeBookTypeSettings, RecipeDisplay, RecipeDisplayEntry, SlotDisplay,
    StonecutterEntry, TrimPattern, TrimPatternRef, UpdateRecipes,
};
pub use scoreboard::{
    DisplaySlot, NumberFormat, ObjectiveMode, RenderType, ResetScore, SetDisplayObjective,
    SetObjective, SetPlayerTeam, SetScore, SidebarTeam, TeamMode, TeamParameters,
};
pub use title::{
    ClearTitles, SetActionBarText, SetSubtitleText, SetTitleText, SetTitlesAnimation, Transfer,
};
pub use waypoint::{
    TrackedWaypoint, Waypoint, WaypointData, WaypointIcon, WaypointId, WaypointOperation,
};

// =============================================================================================
// Shared payloads
// =============================================================================================

/// A dimension and a position in it (`GlobalPos`).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct GlobalPos {
    /// Dimension identifier.
    pub dimension: Identifier,
    /// Block position.
    pub pos: BlockPos,
}

/// A game mode id where `None` is encoded as 0 and `Some(id)` as `id + 1`
/// (`GameType.OPTIONAL_STREAM_CODEC`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OptionalGameMode(pub Option<u8>);

impl Encode for OptionalGameMode {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.0.map_or(0, |id| i32::from(id) + 1)).encode(out)
    }
}

impl Decode for OptionalGameMode {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let raw = VarInt::decode(input)?.0;
        match raw {
            0 => Ok(Self(None)),
            1..=4 => Ok(Self(Some(u8::try_from(raw - 1).unwrap_or_default()))),
            other => Err(DecodeError::InvalidValue {
                what: "optional game mode",
                value: other.into(),
            }),
        }
    }
}

/// Whether `version`'s `CommonPlayerSpawnInfo` carries the hashed seed and the debug flag:
/// 26.3 does, 26.4 dropped both.
fn spawn_info_has_seed_and_debug(version: plank_data::GameVersion) -> bool {
    !version.at_least(plank_data::GameVersion::V26_4)
}

/// Whether the packet being encoded carries the seed and debug fields: the target session
/// during translation, the in-process form (a 26.3-shaped superset) otherwise.
fn encodes_seed_and_debug() -> bool {
    crate::types::packet_encode_version().is_none_or(spawn_info_has_seed_and_debug)
}

/// Whether the packet being decoded carries the seed and debug fields: the source session
/// during translation, the in-process form (a 26.3-shaped superset) otherwise.
fn decodes_seed_and_debug() -> bool {
    crate::types::stack_decode_version().is_none_or(spawn_info_has_seed_and_debug)
}

/// Spawn information shared by Login and Respawn (`CommonPlayerSpawnInfo`).
///
/// The struct is a superset of both versions: `hashed_seed` and `is_debug` are only on the
/// 26.3 wire, so the in-process form keeps every field and the codec writes what the target
/// version has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnInfo {
    /// Network id of the dimension type in the synchronized registry.
    pub dimension_type: VarInt,
    /// Dimension (level) identifier, e.g. `minecraft:overworld`.
    pub dimension: Identifier,
    /// First 8 bytes of the SHA-256 of the world seed.
    pub hashed_seed: i64,
    /// Current game mode id.
    pub game_mode: VarInt,
    /// Previous game mode.
    pub previous_game_mode: OptionalGameMode,
    /// Debug world.
    pub is_debug: bool,
    /// Superflat world (the client draws the sky line at y=0).
    pub is_flat: bool,
    /// Where the player last died.
    pub last_death_location: Option<GlobalPos>,
    /// Ticks before the player can use a portal again.
    pub portal_cooldown: VarInt,
    /// Sea level of the dimension.
    pub sea_level: VarInt,
}

impl Encode for SpawnInfo {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.dimension_type.encode(out)?;
        self.dimension.encode(out)?;
        let seed_and_debug = encodes_seed_and_debug();
        if seed_and_debug {
            self.hashed_seed.encode(out)?;
        }
        self.game_mode.encode(out)?;
        self.previous_game_mode.encode(out)?;
        if seed_and_debug {
            self.is_debug.encode(out)?;
        }
        self.is_flat.encode(out)?;
        self.last_death_location.encode(out)?;
        self.portal_cooldown.encode(out)?;
        self.sea_level.encode(out)
    }
}

impl Decode for SpawnInfo {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let dimension_type = VarInt::decode(input)?;
        let dimension = Identifier::decode(input)?;
        let seed_and_debug = decodes_seed_and_debug();
        let hashed_seed = if seed_and_debug {
            i64::decode(input)?
        } else {
            0
        };
        let game_mode = VarInt::decode(input)?;
        let previous_game_mode = OptionalGameMode::decode(input)?;
        let is_debug = if seed_and_debug {
            bool::decode(input)?
        } else {
            false
        };
        Ok(Self {
            dimension_type,
            dimension,
            hashed_seed,
            game_mode,
            previous_game_mode,
            is_debug,
            is_flat: bool::decode(input)?,
            last_death_location: Option::<GlobalPos>::decode(input)?,
            portal_cooldown: VarInt::decode(input)?,
            sea_level: VarInt::decode(input)?,
        })
    }
}

// =============================================================================================
// Clientbound
// =============================================================================================

/// `minecraft:login` (play): the player joins a world.
#[allow(clippy::struct_excessive_bools)] // mirrors the wire format
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::LOGIN)]
pub struct Login {
    /// The player's entity id.
    pub entity_id: i32,
    /// Hardcore mode.
    pub hardcore: bool,
    /// Every dimension on the server.
    pub levels: Vec<Identifier>,
    /// Max players (unused by the client).
    pub max_players: VarInt,
    /// Server view distance.
    pub view_distance: VarInt,
    /// Server simulation distance.
    pub simulation_distance: VarInt,
    /// Reduced debug info game rule.
    pub reduced_debug_info: bool,
    /// Whether to show the death screen (`!immediateRespawn`).
    pub show_death_screen: bool,
    /// Limited crafting game rule.
    pub do_limited_crafting: bool,
    /// Where the player spawns.
    pub spawn: SpawnInfo,
    /// Whether the server authenticates players (online mode).
    pub online_mode: bool,
    /// Whether the server enforces secure chat.
    pub enforces_secure_chat: bool,
}

/// `minecraft:change_difficulty`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::CHANGE_DIFFICULTY)]
pub struct ChangeDifficulty {
    /// Difficulty id (0–3).
    pub difficulty: VarInt,
    /// Whether the difficulty is locked.
    pub locked: bool,
}

/// `minecraft:player_abilities` (clientbound).
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::PLAYER_ABILITIES)]
pub struct PlayerAbilities {
    /// 1 invulnerable, 2 flying, 4 may fly, 8 instant build.
    pub flags: u8,
    /// Flying speed (default 0.05).
    pub fly_speed: f32,
    /// Walking speed (default 0.1).
    pub walk_speed: f32,
}

/// `minecraft:set_held_slot` (clientbound).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SET_HELD_SLOT)]
pub struct SetHeldSlot {
    /// Hotbar slot (0–8).
    pub slot: VarInt,
}

/// Game event ids of [`GameEvent`].
pub mod game_event {
    /// Rain starts. The wire value is 2: Paper's player weather sends id 2 (Mojang's
    /// `STOP_RAINING` name) for downfall, on join and when rain begins, where vanilla sends 1.
    /// Plank follows Paper (M6 W3 differential).
    pub const START_RAINING: u8 = 2;
    /// Rain stops (wire value 1, sent by Paper when the weather clears).
    pub const STOP_RAINING: u8 = 1;
    /// Change game mode (param = mode id).
    pub const CHANGE_GAME_MODE: u8 = 3;
    /// The rain level changed (param = level, 0 to 1).
    pub const RAIN_LEVEL_CHANGE: u8 = 7;
    /// The thunder level changed (param = level, 0 to 1).
    pub const THUNDER_LEVEL_CHANGE: u8 = 8;
    /// The `immediate_respawn` game rule changed (param = 1 on, 0 off).
    pub const IMMEDIATE_RESPAWN: u8 = 11;
    /// The `limited_crafting` game rule changed (param = 1 on, 0 off).
    pub const LIMITED_CRAFTING: u8 = 12;
    /// Tells the client chunks are coming; required to leave the loading screen.
    pub const LEVEL_CHUNKS_LOAD_START: u8 = 13;
}

/// `minecraft:game_event`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::GAME_EVENT)]
pub struct GameEvent {
    /// Event id (see [`game_event`]).
    pub event: u8,
    /// Event parameter.
    pub param: f32,
}

/// `minecraft:set_chunk_cache_center`: the chunk the player is in.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SET_CHUNK_CACHE_CENTER)]
pub struct SetChunkCacheCenter {
    /// Chunk X.
    pub x: VarInt,
    /// Chunk Z.
    pub z: VarInt,
}

/// `minecraft:set_chunk_cache_radius`: the server's view distance (Paper's level info sends it
/// with every respawn, M10 design D32).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SET_CHUNK_CACHE_RADIUS)]
pub struct SetChunkCacheRadius {
    /// View distance in chunks.
    pub radius: VarInt,
}

/// `minecraft:set_simulation_distance`: the server's simulation distance (Paper's level info
/// sends it with every respawn, M10 design D32).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SET_SIMULATION_DISTANCE)]
pub struct SetSimulationDistance {
    /// Simulation distance in chunks.
    pub distance: VarInt,
}

/// `minecraft:post_effects` (play; `ClientboundPostEffectsPacket`): the player's post-processing
/// shader ids (none in Plank; the respawn sends the empty list, M10 design D32).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::POST_EFFECTS)]
pub struct PostEffects {
    /// The shader ids.
    pub effects: Vec<Identifier>,
}

/// `minecraft:chunk_batch_start` (empty).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::CHUNK_BATCH_START)]
pub struct ChunkBatchStart;

/// `minecraft:chunk_batch_finished`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::CHUNK_BATCH_FINISHED)]
pub struct ChunkBatchFinished {
    /// Number of chunks in the batch.
    pub batch_size: VarInt,
}

/// One heightmap of a chunk: type id and packed values.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct Heightmap {
    /// `Heightmap.Types` id: 1 world surface, 4 motion blocking, 5 motion blocking no leaves.
    pub kind: VarInt,
    /// Values packed as in `SimpleBitStorage`.
    pub data: Vec<i64>,
}

/// A block entity inside a chunk packet.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct ChunkBlockEntity {
    /// `(x & 15) << 4 | (z & 15)`.
    pub packed_xz: u8,
    /// Absolute Y.
    pub y: i16,
    /// Block entity type network id.
    pub kind: VarInt,
    /// Update tag.
    pub data: Nbt,
}

/// The block part of a chunk packet (`ClientboundLevelChunkPacketData`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct ChunkData {
    /// Client heightmaps.
    pub heightmaps: Vec<Heightmap>,
    /// All sections, serialized back to back (the count is implied by the dimension height).
    pub sections: ByteArray,
    /// Block entities.
    pub block_entities: Vec<ChunkBlockEntity>,
}

/// The light part of a chunk or light update packet (`ClientboundLightUpdatePacketData`).
/// Bit `i` of the masks refers to section `min_section - 1 + i` (one extra below and above).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct LightData {
    /// Sections with sky light arrays below.
    pub sky_mask: BitSet,
    /// Sections with block light arrays below.
    pub block_mask: BitSet,
    /// Sections whose sky light is all zero.
    pub empty_sky_mask: BitSet,
    /// Sections whose block light is all zero.
    pub empty_block_mask: BitSet,
    /// 2048-byte sky light arrays in ascending section order.
    pub sky_light: Vec<ByteArray>,
    /// 2048-byte block light arrays in ascending section order.
    pub block_light: Vec<ByteArray>,
}

/// `minecraft:level_chunk_with_light`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::LEVEL_CHUNK_WITH_LIGHT)]
pub struct LevelChunkWithLight {
    /// Chunk X.
    pub x: i32,
    /// Chunk Z.
    pub z: i32,
    /// Blocks, heightmaps and block entities.
    pub chunk: ChunkData,
    /// Light.
    pub light: LightData,
}

/// Relative-movement flags of [`PlayerPosition`].
pub mod relative {
    /// X is relative.
    pub const X: i32 = 1 << 0;
    /// Y is relative.
    pub const Y: i32 = 1 << 1;
    /// Z is relative.
    pub const Z: i32 = 1 << 2;
    /// Yaw is relative.
    pub const Y_ROT: i32 = 1 << 3;
    /// Pitch is relative.
    pub const X_ROT: i32 = 1 << 4;
    /// Velocity X is kept (the packet's delta is added to it).
    pub const DELTA_X: i32 = 1 << 5;
    /// Velocity Y is kept.
    pub const DELTA_Y: i32 = 1 << 6;
    /// Velocity Z is kept.
    pub const DELTA_Z: i32 = 1 << 7;
    /// The kept velocity is rotated with the rotation change.
    pub const ROTATE_DELTA: i32 = 1 << 8;
}

/// `minecraft:player_position`: teleports the player; the client must confirm the id.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::PLAYER_POSITION)]
pub struct PlayerPosition {
    /// Teleport id to confirm.
    pub teleport_id: VarInt,
    /// X.
    pub x: f64,
    /// Y.
    pub y: f64,
    /// Z.
    pub z: f64,
    /// Velocity X.
    pub delta_x: f64,
    /// Velocity Y.
    pub delta_y: f64,
    /// Velocity Z.
    pub delta_z: f64,
    /// Yaw in degrees.
    pub yaw: f32,
    /// Pitch in degrees.
    pub pitch: f32,
    /// Relative flags (see [`relative`]).
    pub relative: i32,
}

/// The entity a [`PlayerLookAt`] faces.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode)]
pub struct LookAtEntity {
    /// The entity id.
    pub entity_id: VarInt,
    /// The anchor on that entity (`EntityAnchorArgument.Anchor` ordinal: 0 feet, 1 eyes).
    pub to_anchor: VarInt,
}

/// `minecraft:player_look_at`: turns the player towards a position or an entity
/// (`ClientboundPlayerLookAtPacket`).
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::PLAYER_LOOK_AT)]
pub struct PlayerLookAt {
    /// The anchor on the player (0 feet, 1 eyes).
    pub from_anchor: VarInt,
    /// Target X.
    pub x: f64,
    /// Target Y.
    pub y: f64,
    /// Target Z.
    pub z: f64,
    /// The entity to keep facing, if any.
    pub entity: Option<LookAtEntity>,
}

/// `minecraft:set_default_spawn_position` (now `RespawnData`).
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_DEFAULT_SPAWN_POSITION)]
pub struct SetDefaultSpawnPosition {
    /// Dimension of the spawn point.
    pub dimension: Identifier,
    /// Spawn block.
    pub pos: BlockPos,
    /// Yaw.
    pub yaw: f32,
    /// Pitch.
    pub pitch: f32,
}

/// `minecraft:keep_alive` (clientbound).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::KEEP_ALIVE)]
pub struct KeepAlive {
    /// Challenge the client must echo.
    pub id: i64,
}

/// `minecraft:initialize_border`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::INITIALIZE_BORDER)]
pub struct InitializeBorder {
    /// Center X.
    pub center_x: f64,
    /// Center Z.
    pub center_z: f64,
    /// Current diameter.
    pub old_size: f64,
    /// Target diameter.
    pub new_size: f64,
    /// Ticks until the target diameter is reached.
    pub lerp_time: VarLong,
    /// Maximum diameter (portal teleport bound).
    pub absolute_max_size: VarInt,
    /// Warning distance in blocks.
    pub warning_blocks: VarInt,
    /// Warning time in seconds.
    pub warning_time: VarInt,
}

/// `minecraft:set_border_center`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_BORDER_CENTER)]
pub struct SetBorderCenter {
    /// The new centre X.
    pub center_x: f64,
    /// The new centre Z.
    pub center_z: f64,
}

/// `minecraft:set_border_lerp_size`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_BORDER_LERP_SIZE)]
pub struct SetBorderLerpSize {
    /// The current diameter.
    pub old_size: f64,
    /// The target diameter.
    pub new_size: f64,
    /// Ticks until the target is reached.
    pub lerp_time: VarLong,
}

/// `minecraft:set_border_size`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_BORDER_SIZE)]
pub struct SetBorderSize {
    /// The new diameter.
    pub size: f64,
}

/// `minecraft:set_border_warning_delay`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_BORDER_WARNING_DELAY)]
pub struct SetBorderWarningDelay {
    /// The warning time, in seconds.
    pub warning_delay: VarInt,
}

/// `minecraft:set_border_warning_distance`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_BORDER_WARNING_DISTANCE)]
pub struct SetBorderWarningDistance {
    /// The warning distance, in blocks.
    pub warning_blocks: VarInt,
}

/// The state of one world clock in [`SetTime`].
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct ClockState {
    /// `minecraft:world_clock` network id.
    pub clock: VarInt,
    /// Total ticks of the clock.
    pub total_ticks: VarLong,
    /// Fractional tick.
    pub partial_tick: f32,
    /// Ticks per tick (0 when paused).
    pub rate: f32,
}

/// `minecraft:set_time`: game time and world clocks.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_TIME)]
pub struct SetTime {
    /// Game time in ticks.
    pub game_time: i64,
    /// Clock states.
    pub clocks: Vec<ClockState>,
}

/// `minecraft:ticking_state`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::TICKING_STATE)]
pub struct TickingState {
    /// Ticks per second.
    pub tick_rate: f32,
    /// Whether the game is frozen (`/tick freeze`).
    pub frozen: bool,
}

/// `minecraft:ticking_step`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::TICKING_STEP)]
pub struct TickingStep {
    /// Remaining steps while frozen.
    pub steps: VarInt,
}

/// `minecraft:disconnect` (play): reason as NBT text.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::DISCONNECT)]
pub struct Disconnect {
    /// Disconnect reason.
    pub reason: TextComponent,
}

/// `minecraft:custom_payload` (play, clientbound): a plugin channel message.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::CUSTOM_PAYLOAD)]
pub struct CustomPayload {
    /// Channel identifier.
    pub channel: Identifier,
    /// Channel data (rest of the packet).
    pub data: RawBytes,
}

/// `minecraft:system_chat`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SYSTEM_CHAT)]
pub struct SystemChat {
    /// Message.
    pub content: TextComponent,
    /// Show above the hotbar instead of in chat.
    pub overlay: bool,
}

/// Player info update action ids (bit positions).
pub mod player_info_action {
    /// Add a player (name and properties).
    pub const ADD_PLAYER: u8 = 0;
    /// Chat session.
    pub const INITIALIZE_CHAT: u8 = 1;
    /// Game mode.
    pub const UPDATE_GAME_MODE: u8 = 2;
    /// Listed in the tab list.
    pub const UPDATE_LISTED: u8 = 3;
    /// Latency.
    pub const UPDATE_LATENCY: u8 = 4;
    /// Display name.
    pub const UPDATE_DISPLAY_NAME: u8 = 5;
    /// Tab list order.
    pub const UPDATE_LIST_ORDER: u8 = 6;
    /// Hat layer visibility.
    pub const UPDATE_HAT: u8 = 7;
}

/// One entry of [`PlayerInfoUpdate`]. Only the fields of enabled actions are written; decoding
/// leaves the others at their defaults (and the profile name empty without `ADD_PLAYER`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerInfoEntry {
    /// Profile (UUID always; name and properties for `ADD_PLAYER`).
    pub profile: GameProfile,
    /// `INITIALIZE_CHAT`: the player's chat session, if any.
    pub chat_session: Option<RemoteChatSessionData>,
    /// `UPDATE_GAME_MODE`.
    pub game_mode: i32,
    /// `UPDATE_LISTED`.
    pub listed: bool,
    /// `UPDATE_LATENCY` in milliseconds.
    pub latency: i32,
    /// `UPDATE_DISPLAY_NAME`.
    pub display_name: Option<TextComponent>,
    /// `UPDATE_LIST_ORDER`.
    pub list_order: i32,
    /// `UPDATE_HAT`.
    pub show_hat: bool,
}

/// `minecraft:player_info_update`: tab list and player profile changes.
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = cb::PLAYER_INFO_UPDATE)]
pub struct PlayerInfoUpdate {
    /// Bit mask of action ids (see [`player_info_action`]).
    pub actions: u8,
    /// Entries.
    pub entries: Vec<PlayerInfoEntry>,
}

impl Encode for PlayerInfoUpdate {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        use player_info_action as a;
        let has = |action: u8| self.actions & (1 << action) != 0;
        self.actions.encode(out)?;
        let len = i32::try_from(self.entries.len())
            .map_err(|_| EncodeError::CollectionTooLarge(self.entries.len()))?;
        VarInt(len).encode(out)?;
        for entry in &self.entries {
            entry.profile.id.encode(out)?;
            if has(a::ADD_PLAYER) {
                // Name and properties, i.e. a GameProfile without its UUID.
                write_profile_name_and_properties(&entry.profile, out)?;
            }
            if has(a::INITIALIZE_CHAT) {
                entry.chat_session.encode(out)?;
            }
            if has(a::UPDATE_GAME_MODE) {
                VarInt(entry.game_mode).encode(out)?;
            }
            if has(a::UPDATE_LISTED) {
                entry.listed.encode(out)?;
            }
            if has(a::UPDATE_LATENCY) {
                VarInt(entry.latency).encode(out)?;
            }
            if has(a::UPDATE_DISPLAY_NAME) {
                entry.display_name.encode(out)?;
            }
            if has(a::UPDATE_LIST_ORDER) {
                VarInt(entry.list_order).encode(out)?;
            }
            if has(a::UPDATE_HAT) {
                entry.show_hat.encode(out)?;
            }
        }
        Ok(())
    }
}

impl Decode for PlayerInfoUpdate {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        use player_info_action as a;
        let actions = u8::decode(input)?;
        let has = |action: u8| actions & (1 << action) != 0;
        let count = read_length(input)?;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let id = Uuid::decode(input)?;
            let profile = if has(a::ADD_PLAYER) {
                read_profile_name_and_properties(id, input)?
            } else {
                GameProfile {
                    id,
                    name: String::new(),
                    properties: Vec::new(),
                }
            };
            let mut entry = PlayerInfoEntry {
                profile,
                chat_session: None,
                game_mode: 0,
                listed: false,
                latency: 0,
                display_name: None,
                list_order: 0,
                show_hat: false,
            };
            if has(a::INITIALIZE_CHAT) {
                entry.chat_session = Option::decode(input)?;
            }
            if has(a::UPDATE_GAME_MODE) {
                entry.game_mode = VarInt::decode(input)?.0;
            }
            if has(a::UPDATE_LISTED) {
                entry.listed = bool::decode(input)?;
            }
            if has(a::UPDATE_LATENCY) {
                entry.latency = VarInt::decode(input)?.0;
            }
            if has(a::UPDATE_DISPLAY_NAME) {
                entry.display_name = Option::decode(input)?;
            }
            if has(a::UPDATE_LIST_ORDER) {
                entry.list_order = VarInt::decode(input)?.0;
            }
            if has(a::UPDATE_HAT) {
                entry.show_hat = bool::decode(input)?;
            }
            entries.push(entry);
        }
        Ok(Self { actions, entries })
    }
}

impl PlayerInfoUpdate {
    /// A latency-only update (`UPDATE_LATENCY`) for `(uuid, latency in ms)` pairs, as sent to
    /// everyone periodically.
    pub fn latency(entries: impl IntoIterator<Item = (Uuid, i32)>) -> Self {
        Self {
            actions: 1 << player_info_action::UPDATE_LATENCY,
            entries: entries
                .into_iter()
                .map(|(id, latency)| PlayerInfoEntry {
                    profile: GameProfile {
                        id,
                        name: String::new(),
                        properties: Vec::new(),
                    },
                    chat_session: None,
                    game_mode: 0,
                    listed: false,
                    latency,
                    display_name: None,
                    list_order: 0,
                    show_hat: false,
                })
                .collect(),
        }
    }
}

/// `minecraft:player_info_remove`: removes players from the tab list.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::PLAYER_INFO_REMOVE)]
pub struct PlayerInfoRemove {
    /// Profile UUIDs.
    pub profile_ids: Vec<Uuid>,
}

// =============================================================================================
// Serverbound
// =============================================================================================

/// `minecraft:accept_teleportation`: confirms a [`PlayerPosition`]. Since 26.1 it also echoes
/// the position and rotation the client applied.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = sb::ACCEPT_TELEPORTATION)]
pub struct AcceptTeleportation {
    /// The confirmed teleport id.
    pub teleport_id: VarInt,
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

/// `minecraft:chunk_batch_received`: client-side chunk throughput feedback.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = sb::CHUNK_BATCH_RECEIVED)]
pub struct ChunkBatchReceived {
    /// Chunks per tick the client wants.
    pub desired_chunks_per_tick: f32,
}

/// `minecraft:client_tick_end` (empty).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CLIENT_TICK_END)]
pub struct ClientTickEnd;

/// `minecraft:client_information` (play).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CLIENT_INFORMATION)]
pub struct ClientInformationPacket(pub ClientInformation);

/// `minecraft:custom_payload` (play, serverbound). Vanilla's codec bounds the data to
/// 32767 bytes (`ServerboundCustomPayloadPacket`, both versions).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CUSTOM_PAYLOAD)]
pub struct ServerboundCustomPayload {
    /// Channel identifier.
    pub channel: Identifier,
    /// Channel data (rest of the packet, at most 32767 bytes).
    pub data: BoundedRawBytes<32767>,
}

/// `minecraft:keep_alive` (serverbound).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::KEEP_ALIVE)]
pub struct KeepAliveResponse {
    /// The echoed challenge.
    pub id: i64,
}

/// Movement flags: bit 0 on ground, bit 1 horizontal collision.
pub mod move_flags {
    /// The player is on the ground.
    pub const ON_GROUND: u8 = 1;
    /// The player collides horizontally.
    pub const HORIZONTAL_COLLISION: u8 = 2;
}

/// `minecraft:move_player_pos`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = sb::MOVE_PLAYER_POS)]
pub struct MovePlayerPos {
    /// X.
    pub x: f64,
    /// Feet Y.
    pub y: f64,
    /// Z.
    pub z: f64,
    /// See [`move_flags`].
    pub flags: u8,
}

/// `minecraft:move_player_pos_rot`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = sb::MOVE_PLAYER_POS_ROT)]
pub struct MovePlayerPosRot {
    /// X.
    pub x: f64,
    /// Feet Y.
    pub y: f64,
    /// Z.
    pub z: f64,
    /// Yaw.
    pub yaw: f32,
    /// Pitch.
    pub pitch: f32,
    /// See [`move_flags`].
    pub flags: u8,
}

/// `minecraft:move_player_rot`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = sb::MOVE_PLAYER_ROT)]
pub struct MovePlayerRot {
    /// Yaw.
    pub yaw: f32,
    /// Pitch.
    pub pitch: f32,
    /// See [`move_flags`].
    pub flags: u8,
}

/// `minecraft:move_player_status_only`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::MOVE_PLAYER_STATUS_ONLY)]
pub struct MovePlayerStatusOnly {
    /// See [`move_flags`].
    pub flags: u8,
}

/// `minecraft:move_vehicle` (serverbound): the client moved the vehicle it controls
/// (`ServerboundMoveVehiclePacket`: its position and rotation, then whether it is on the
/// ground).
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = sb::MOVE_VEHICLE)]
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
    /// Whether the vehicle is on the ground.
    pub on_ground: bool,
}

/// `minecraft:paddle_boat` (serverbound): the paddles of the boat the sender controls
/// (`ServerboundPaddleBoatPacket`: the left and right paddle states).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PADDLE_BOAT)]
pub struct PaddleBoat {
    /// Whether the left paddle is rowing.
    pub left: bool,
    /// Whether the right paddle is rowing.
    pub right: bool,
}

/// `minecraft:change_game_mode` (serverbound): the F3+F4 gamemode switcher
/// (`ServerboundChangeGameModePacket`: the game mode id).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CHANGE_GAME_MODE)]
pub struct ChangeGameMode {
    /// The game mode id (0 survival, 1 creative, 2 adventure, 3 spectator).
    pub mode: VarInt,
}

/// `minecraft:change_difficulty` (serverbound): the difficulty the client asks for
/// (`ServerboundChangeDifficultyPacket`: the difficulty id).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CHANGE_DIFFICULTY)]
pub struct ServerboundChangeDifficulty {
    /// The difficulty id (0 peaceful, 1 easy, 2 normal, 3 hard).
    pub difficulty: VarInt,
}

/// `minecraft:lock_difficulty` (serverbound): whether the difficulty is locked
/// (`ServerboundLockDifficultyPacket`).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::LOCK_DIFFICULTY)]
pub struct LockDifficulty {
    /// Whether the difficulty is locked.
    pub locked: bool,
}

/// `minecraft:teleport_to_entity` (serverbound): the spectator menu's teleport to an
/// entity (`ServerboundTeleportToEntityPacket`: the entity's UUID).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::TELEPORT_TO_ENTITY)]
pub struct TeleportToEntity {
    /// The entity UUID.
    pub entity: Uuid,
}

/// `minecraft:ping_request` (serverbound, play): the client's ping
/// (`ServerboundPingRequestPacket`); the server echoes it in `pong_response`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PING_REQUEST)]
pub struct PingRequest {
    /// The ping time echoed back.
    pub time: i64,
}

/// `minecraft:pong_response` (clientbound, play): the answer to a play
/// `ping_request` (`ClientboundPongResponsePacket`).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::PONG_RESPONSE)]
pub struct PongResponse {
    /// The ping time of the request.
    pub time: i64,
}

/// `minecraft:player_loaded` (empty): the client finished loading the world.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PLAYER_LOADED)]
pub struct PlayerLoaded;

/// Actions of [`PlayerCommand`]. Sneaking is not a command since 1.21.6: it is the `SHIFT`
/// flag of [`PlayerInput`].
pub mod player_command_action {
    /// Leave a bed.
    pub const STOP_SLEEPING: i32 = 0;
    /// Start sprinting.
    pub const START_SPRINTING: i32 = 1;
    /// Stop sprinting.
    pub const STOP_SPRINTING: i32 = 2;
    /// Start a horse jump (data: jump strength 0–100).
    pub const START_RIDING_JUMP: i32 = 3;
    /// Stop a horse jump.
    pub const STOP_RIDING_JUMP: i32 = 4;
    /// Open the vehicle's inventory.
    pub const OPEN_INVENTORY: i32 = 5;
    /// Start gliding with an elytra.
    pub const START_FALL_FLYING: i32 = 6;
}

/// `minecraft:player_command`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PLAYER_COMMAND)]
pub struct PlayerCommand {
    /// The player's entity id.
    pub entity_id: VarInt,
    /// Action (see [`player_command_action`]).
    pub action: VarInt,
    /// Extra data (horse jump strength).
    pub data: VarInt,
}

/// Flags of [`PlayerInput`].
pub mod input_flags {
    /// Forward key.
    pub const FORWARD: u8 = 1;
    /// Backward key.
    pub const BACKWARD: u8 = 2;
    /// Left key.
    pub const LEFT: u8 = 4;
    /// Right key.
    pub const RIGHT: u8 = 8;
    /// Jump key.
    pub const JUMP: u8 = 16;
    /// Sneak key (the player crouches).
    pub const SHIFT: u8 = 32;
    /// Sprint key.
    pub const SPRINT: u8 = 64;
}

/// `minecraft:player_input`: the movement keys held by the client.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PLAYER_INPUT)]
pub struct PlayerInput {
    /// See [`input_flags`].
    pub flags: u8,
}

/// `minecraft:player_abilities` (serverbound): whether the player is flying.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PLAYER_ABILITIES)]
pub struct ServerboundPlayerAbilities {
    /// Bit 0x02: flying (other bits are ignored).
    pub flags: u8,
}

impl ServerboundPlayerAbilities {
    /// Flag bit of [`Self::flags`] set while flying.
    pub const FLYING: u8 = 2;

    /// Whether the client says it is flying.
    pub const fn is_flying(&self) -> bool {
        self.flags & Self::FLYING != 0
    }
}

/// `minecraft:punch` (empty): the player swung its main hand at nothing. 26.x replacement of
/// the serverbound `swing` packet; the server answers with a [`SwingAnimation`] to the other
/// players.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PUNCH)]
pub struct Punch;

/// `minecraft:block_entity_tag_query` (serverbound): a gamemaster asks for a block entity's
/// saved data (`BlockEntity.saveWithoutMetadata`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::BLOCK_ENTITY_TAG_QUERY)]
pub struct BlockEntityTagQuery {
    /// The client's id for the answer ([`TagQuery::transaction_id`]).
    pub transaction_id: VarInt,
    /// The block entity's position.
    pub pos: BlockPos,
}

/// `minecraft:entity_tag_query` (serverbound): a gamemaster asks for an entity's saved data
/// without its type id (`Entity.saveWithoutId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::ENTITY_TAG_QUERY)]
pub struct EntityTagQuery {
    /// The client's id for the answer ([`TagQuery::transaction_id`]).
    pub transaction_id: VarInt,
    /// The entity's id.
    pub entity_id: VarInt,
}

/// `minecraft:tag_query` (clientbound): the answer to a [`BlockEntityTagQuery`] or
/// [`EntityTagQuery`].
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::TAG_QUERY)]
pub struct TagQuery {
    /// The transaction id of the query.
    pub transaction_id: VarInt,
    /// The requested saved data; absent when a block entity query found no block entity.
    pub tag: Nbt,
}

/// One entry of [`SetGameRule`] and [`GameRuleValues`]: a game rule's registry id and the
/// text of its value.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct GameRuleEntry {
    /// The rule's id, e.g. `minecraft:keep_inventory`.
    pub game_rule: Identifier,
    /// The value in the rule's serialized form (`GameRule.deserialize` reads it).
    pub value: String,
}

/// `minecraft:game_rule_values` (clientbound): every game rule of the level with its
/// serialized value, the answer to a client command asking for them.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::GAME_RULE_VALUES)]
pub struct GameRuleValues {
    /// The rules, in no particular order.
    pub values: Vec<GameRuleEntry>,
}

/// `minecraft:set_game_rule` (serverbound): the changes made on the game rules screen.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Packet)]
#[packet(id = sb::SET_GAME_RULE)]
pub struct SetGameRule {
    /// The changed rules, in screen order.
    pub entries: Vec<GameRuleEntry>,
}

/// The identifier form has the limits of the registry-id form
/// ([`crate::game_rule_wire`]): the number of entries and the length of a value.
impl Decode for SetGameRule {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let len = read_length(input)?;
        if len > MAX_ENTRIES {
            return Err(DecodeError::InvalidLength(
                i64::try_from(len).unwrap_or(i64::MAX),
            ));
        }
        let mut entries = Vec::with_capacity(len);
        for _ in 0..len {
            entries.push(GameRuleEntry {
                game_rule: Identifier::decode(input)?,
                value: BoundedString::<MAX_VALUE_CHARS>::decode(input)?.0,
            });
        }
        Ok(Self { entries })
    }
}

/// `minecraft:configuration_acknowledged` (play, serverbound, empty): answers a requested
/// switch to the configuration state. Plank never requests that switch from play, so the
/// game refuses it (see `game::ServerState`).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CONFIGURATION_ACKNOWLEDGED)]
pub struct ConfigurationAcknowledged;

/// `minecraft:cookie_response` (play, serverbound): the answer to a cookie query. The
/// server asks for none in play, so the game refuses it with the unexpected-query
/// disconnect, as the official common listener does.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::COOKIE_RESPONSE)]
pub struct CookieResponse {
    /// The cookie key being answered.
    pub key: Identifier,
    /// The cookie payload (at most 5120 bytes), when the client has the cookie.
    pub payload: Option<BoundedByteArray<5120>>,
}

/// `minecraft:resource_pack` (serverbound): resource pack status, answered in play to a pack
/// pushed outside the configuration phase. The action ordinals are
/// [`crate::packets::configuration::resource_pack_action`]'s.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::RESOURCE_PACK)]
pub struct ResourcePackResponse {
    /// Pack id.
    pub id: Uuid,
    /// Status action ordinal.
    pub action: VarInt,
}

serverbound_enum! {
    /// Serverbound packets of the play state that Plank handles.
    pub enum Serverbound {
        AcceptTeleportation(AcceptTeleportation),
        Attack(Attack),
        BlockEntityTagQuery(BlockEntityTagQuery),
        BundleItemSelected(BundleItemSelected),
        Chat(Chat),
        ChatAck(ChatAck),
        ChatCommand(ChatCommand),
        ChatCommandSigned(ChatCommandSigned),
        ChangeDifficulty(ServerboundChangeDifficulty),
        ChangeGameMode(ChangeGameMode),
        ChatSessionUpdate(ChatSessionUpdate),
        ChunkBatchReceived(ChunkBatchReceived),
        ClientCommand(ClientCommand),
        ClientTickEnd(ClientTickEnd),
        ClientInformation(ClientInformationPacket),
        CommandSuggestion(CommandSuggestion),
        ConfigurationAcknowledged(ConfigurationAcknowledged),
        ContainerButtonClick(ContainerButtonClick),
        ContainerClick(ContainerClick),
        ContainerClose(ServerboundContainerClose),
        ContainerSlotStateChanged(ContainerSlotStateChanged),
        CookieResponse(CookieResponse),
        CustomPayload(ServerboundCustomPayload),
        CustomClickAction(CustomClickAction),
        DebugSubscriptionRequest(DebugSubscriptionRequest),
        EditBook(EditBook),
        EntityTagQuery(EntityTagQuery),
        Interact(Interact),
        JigsawGenerate(JigsawGenerate),
        KeepAlive(KeepAliveResponse),
        LockDifficulty(LockDifficulty),
        MovePlayerPos(MovePlayerPos),
        MovePlayerPosRot(MovePlayerPosRot),
        MovePlayerRot(MovePlayerRot),
        MovePlayerStatusOnly(MovePlayerStatusOnly),
        MoveVehicle(MoveVehicle),
        PaddleBoat(PaddleBoat),
        PickItemFromBlock(PickItemFromBlock),
        PickItemFromEntity(PickItemFromEntity),
        PingRequest(PingRequest),
        PlaceRecipe(PlaceRecipe),
        PlayerAbilities(ServerboundPlayerAbilities),
        PlayerAction(PlayerAction),
        PlayerCommand(PlayerCommand),
        PlayerInput(PlayerInput),
        PlayerLoaded(PlayerLoaded),
        Punch(Punch),
        RecipeBookChangeSettings(RecipeBookChangeSettings),
        RecipeBookSeenRecipe(RecipeBookSeenRecipe),
        RenameItem(RenameItem),
        ResourcePack(ResourcePackResponse),
        SeenAdvancements(SeenAdvancements),
        SelectTrade(SelectTrade),
        SetBeacon(SetBeacon),
        SetCarriedItem(SetCarriedItem),
        SetCommandBlock(SetCommandBlock),
        SetCommandMinecart(SetCommandMinecart),
        SetCreativeModeSlot(SetCreativeModeSlot),
        SetGameRule(SetGameRule),
        SetJigsawBlock(SetJigsawBlock),
        SetStructureBlock(SetStructureBlock),
        SignUpdate(SignUpdate),
        SpectatorAction(SpectatorAction),
        TeleportToEntity(TeleportToEntity),
        UseItem(UseItem),
        UseItemOn(UseItemOn),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::Unknown;
    use crate::{decode_exact, encode_packet};

    #[test]
    fn custom_payload_round_trips_both_ways() {
        let packet = CustomPayload {
            channel: Identifier::parse("minecraft:register").unwrap(),
            data: RawBytes(b"a:b\0c:d".to_vec()),
        };
        let bytes = encode_packet(&packet).unwrap();
        // Packet id, then the channel string, then the raw rest.
        assert_eq!(bytes[0], u8::try_from(cb::CUSTOM_PAYLOAD).unwrap());
        assert_eq!(decode_exact::<CustomPayload>(&bytes[1..]).unwrap(), packet);
        let incoming = decode_exact::<ServerboundCustomPayload>(&bytes[1..]).unwrap();
        assert_eq!(incoming.channel, packet.channel);
        assert_eq!(incoming.data.0, packet.data.0);
    }

    /// Vanilla's serverbound custom payload codec allows at most 32767 data bytes
    /// (`ServerboundCustomPayloadPacket`, both versions); more is a decode error.
    #[test]
    fn serverbound_custom_payload_data_is_limited_to_32767_bytes() {
        let mut body = Vec::new();
        Identifier::parse("minecraft:brand")
            .unwrap()
            .encode(&mut body)
            .unwrap();
        body.extend_from_slice(&vec![7u8; 32767]);
        assert!(decode_exact::<ServerboundCustomPayload>(&body).is_ok());
        body.push(7);
        assert!(decode_exact::<ServerboundCustomPayload>(&body).is_err());
    }

    /// `configuration_acknowledged` and `cookie_response` are play packets with no payload
    /// beyond the cookie key and its optional data; both decode as their own variants so
    /// the game can refuse them (neither was asked for in play).
    #[test]
    fn configuration_acknowledged_and_cookie_response_decode_in_play() {
        assert_eq!(
            Serverbound::decode(sb::CONFIGURATION_ACKNOWLEDGED, &[]).unwrap(),
            Serverbound::ConfigurationAcknowledged(ConfigurationAcknowledged)
        );
        let key = Identifier::parse("minecraft:brand").unwrap();
        let mut body = Vec::new();
        key.encode(&mut body).unwrap();
        body.push(0);
        assert_eq!(
            Serverbound::decode(sb::COOKIE_RESPONSE, &body).unwrap(),
            Serverbound::CookieResponse(CookieResponse {
                key: key.clone(),
                payload: None,
            })
        );
        let mut body = Vec::new();
        key.encode(&mut body).unwrap();
        body.push(1);
        crate::types::BoundedByteArray::<5120>(vec![1, 2, 3])
            .encode(&mut body)
            .unwrap();
        assert_eq!(
            Serverbound::decode(sb::COOKIE_RESPONSE, &body).unwrap(),
            Serverbound::CookieResponse(CookieResponse {
                key,
                payload: Some(crate::types::BoundedByteArray(vec![1, 2, 3])),
            })
        );
    }

    #[test]
    fn open_book_round_trips_both_hands() {
        let main = OpenBook {
            hand: InteractionHand::MainHand,
        };
        let off = OpenBook {
            hand: InteractionHand::OffHand,
        };
        let main_bytes = encode_packet(&main).unwrap();
        let off_bytes = encode_packet(&off).unwrap();
        assert_eq!(main_bytes, [60, 0]);
        assert_eq!(off_bytes, [60, 1]);
        // A 26.3 session gets 26.3's packet id.
        let old = crate::version::VersionAdapter::new(plank_data::GameVersion::V26_3);
        for (canonical, hand) in [(&main_bytes, 0), (&off_bytes, 1)] {
            let sent = old.clientbound(crate::State::Play, canonical).unwrap();
            assert_eq!(sent, [59, hand]);
        }
        assert_eq!(decode_exact::<OpenBook>(&main_bytes[1..]).unwrap(), main);
        assert_eq!(decode_exact::<OpenBook>(&off_bytes[1..]).unwrap(), off);
    }

    #[test]
    fn m11d_move_vehicle_round_trips() {
        let packet = MoveVehicle {
            x: 1.5,
            y: 64.0,
            z: -2.5,
            yaw: 90.0,
            pitch: -10.0,
            on_ground: true,
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(bytes[0], u8::try_from(sb::MOVE_VEHICLE).unwrap());
        assert_eq!(decode_exact::<MoveVehicle>(&bytes[1..]).unwrap(), packet);
    }

    #[test]
    fn paddle_boat_round_trips() {
        let packet = PaddleBoat {
            left: true,
            right: false,
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(bytes[0], u8::try_from(sb::PADDLE_BOAT).unwrap());
        assert_eq!(decode_exact::<PaddleBoat>(&bytes[1..]).unwrap(), packet);
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::PaddleBoat(packet)
        );
    }

    #[test]
    fn play_gaps_serverbound_packets_round_trip() {
        let cases = [
            Serverbound::ChangeGameMode(ChangeGameMode { mode: VarInt(3) }),
            Serverbound::ChangeDifficulty(ServerboundChangeDifficulty {
                difficulty: VarInt(2),
            }),
            Serverbound::LockDifficulty(LockDifficulty { locked: true }),
            Serverbound::SeenAdvancements(SeenAdvancements {
                action: SeenAdvancementsAction::OpenedTab,
                tab: Some(Identifier::minecraft("story/root").unwrap()),
            }),
            Serverbound::SeenAdvancements(SeenAdvancements {
                action: SeenAdvancementsAction::ClosedScreen,
                tab: None,
            }),
            Serverbound::TeleportToEntity(TeleportToEntity {
                entity: Uuid::from_u128(7),
            }),
        ];
        for case in cases {
            let bytes = match &case {
                Serverbound::ChangeGameMode(p) => encode_packet(p),
                Serverbound::ChangeDifficulty(p) => encode_packet(p),
                Serverbound::LockDifficulty(p) => encode_packet(p),
                Serverbound::SeenAdvancements(p) => encode_packet(p),
                Serverbound::TeleportToEntity(p) => encode_packet(p),
                _ => unreachable!(),
            }
            .unwrap();
            assert_eq!(Serverbound::decode_packet(&bytes).unwrap(), case);
        }
        // The closed screen carries no tab bytes; an unknown action is refused.
        let closed = encode_packet(&SeenAdvancements {
            action: SeenAdvancementsAction::ClosedScreen,
            tab: None,
        })
        .unwrap();
        assert_eq!(closed, [u8::try_from(sb::SEEN_ADVANCEMENTS).unwrap(), 1]);
        assert!(decode_exact::<SeenAdvancements>(&[2]).is_err());
    }

    #[test]
    fn play_ping_pong_round_trip() {
        let request = PingRequest {
            time: 0x1234_5678_i64,
        };
        let bytes = encode_packet(&request).unwrap();
        assert_eq!(bytes[0], u8::try_from(sb::PING_REQUEST).unwrap());
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::PingRequest(request.clone())
        );
        // A 26.3 session uses 26.3's ids (request 38, response 63).
        let old = crate::version::VersionAdapter::new(plank_data::GameVersion::V26_3);
        assert_eq!(
            old.clientbound(
                crate::State::Play,
                &encode_packet(&PongResponse { time: 5 }).unwrap()
            )
            .unwrap()[0],
            63
        );
        let response = PongResponse { time: request.time };
        let bytes = encode_packet(&response).unwrap();
        assert_eq!(bytes[0], u8::try_from(cb::PONG_RESPONSE).unwrap());
        assert_eq!(decode_exact::<PongResponse>(&bytes[1..]).unwrap(), response);
    }

    #[test]
    fn optional_game_mode_encoding() {
        let mut out = Vec::new();
        OptionalGameMode(None).encode(&mut out).unwrap();
        OptionalGameMode(Some(1)).encode(&mut out).unwrap();
        assert_eq!(out, [0, 2]);
        assert_eq!(
            decode_exact::<OptionalGameMode>(&[4]).unwrap(),
            OptionalGameMode(Some(3))
        );
        assert!(decode_exact::<OptionalGameMode>(&[5]).is_err());
    }

    #[test]
    fn player_info_add_player_layout() {
        let packet = PlayerInfoUpdate {
            actions: (1 << player_info_action::ADD_PLAYER)
                | (1 << player_info_action::UPDATE_LISTED),
            entries: vec![PlayerInfoEntry {
                profile: GameProfile::offline("Steve"),
                chat_session: None,
                game_mode: 0,
                listed: true,
                latency: 0,
                display_name: None,
                list_order: 0,
                show_hat: true,
            }],
        };
        let bytes = encode_packet(&packet).unwrap();
        let mut expected = vec![72, 0b1001, 1];
        expected.extend_from_slice(GameProfile::offline("Steve").id.as_bytes());
        expected.extend_from_slice(&[5, b'S', b't', b'e', b'v', b'e', 0, 1]);
        assert_eq!(bytes, expected);
    }

    #[test]
    fn m10_respawn_level_info_layouts() {
        // Packet id, then a VarInt each; the post effects as an empty list.
        let radius = encode_packet(&SetChunkCacheRadius { radius: VarInt(10) }).unwrap();
        assert_eq!(
            radius,
            [u8::try_from(cb::SET_CHUNK_CACHE_RADIUS).unwrap(), 10]
        );
        let simulation = encode_packet(&SetSimulationDistance {
            distance: VarInt(8),
        })
        .unwrap();
        assert_eq!(
            simulation,
            [u8::try_from(cb::SET_SIMULATION_DISTANCE).unwrap(), 8]
        );
        let none = PostEffects {
            effects: Vec::new(),
        };
        let bytes = encode_packet(&none).unwrap();
        assert_eq!(bytes, [u8::try_from(cb::POST_EFFECTS).unwrap(), 0]);
        assert_eq!(decode_exact::<PostEffects>(&bytes[1..]).unwrap(), none);
    }

    #[test]
    fn movement_packets_decode() {
        let packet = MovePlayerPosRot {
            x: 1.0,
            y: 2.0,
            z: 3.0,
            yaw: 90.0,
            pitch: 0.0,
            flags: 1,
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::MovePlayerPosRot(packet)
        );
    }

    fn sample_entry(name: &str) -> PlayerInfoEntry {
        PlayerInfoEntry {
            profile: GameProfile::offline(name),
            chat_session: Some(RemoteChatSessionData {
                session_id: Uuid::from_u128(9),
                public_key: ProfilePublicKeyData {
                    expires_at: 1_700_000_000_000,
                    key: crate::types::BoundedByteArray(vec![3; 294]),
                    key_signature: crate::types::BoundedByteArray(vec![4; 512]),
                },
            }),
            game_mode: 1,
            listed: true,
            latency: 42,
            display_name: Some(TextComponent::text(name).insertion(name)),
            list_order: -3,
            show_hat: true,
        }
    }

    #[test]
    fn player_info_update_round_trips_every_action() {
        let packet = PlayerInfoUpdate {
            actions: 0xFF,
            entries: vec![sample_entry("Steve"), sample_entry("Alex")],
        };
        let bytes = encode_packet(&packet).unwrap();
        let (id, body) = crate::frame::split_packet_id(&bytes).unwrap();
        assert_eq!(id, PlayerInfoUpdate::ID);
        assert_eq!(decode_exact::<PlayerInfoUpdate>(body).unwrap(), packet);
    }

    #[test]
    fn latency_only_update() {
        let id = GameProfile::offline("Steve").id;
        let packet = PlayerInfoUpdate::latency([(id, 150)]);
        let bytes = encode_packet(&packet).unwrap();
        let mut expected = vec![72, 0x10, 1];
        expected.extend_from_slice(id.as_bytes());
        expected.extend_from_slice(&[0x96, 0x01]);
        assert_eq!(bytes, expected);
        let decoded = decode_exact::<PlayerInfoUpdate>(&bytes[1..]).unwrap();
        assert_eq!(decoded, packet);
        assert_eq!(decoded.entries[0].latency, 150);
        assert_eq!(decoded.entries[0].profile.name, "");
    }

    #[test]
    fn new_serverbound_packets_decode() {
        let chat = Chat {
            message: "hi".into(),
            timestamp: 5,
            salt: 6,
            signature: None,
            last_seen: LastSeenUpdate::default(),
        };
        let command = ChatCommandSigned {
            command: "msg Alex hi".into(),
            timestamp: 7,
            salt: 8,
            argument_signatures: ArgumentSignatures(vec![ArgumentSignature {
                name: "Alex".into(),
                signature: MessageSignature(Box::new([0x11; 256])),
            }]),
            last_seen: LastSeenUpdate::default(),
        };
        let cases = [
            Serverbound::Chat(chat.clone()),
            Serverbound::ChatAck(ChatAck { offset: VarInt(3) }),
            Serverbound::ChatCommandSigned(command.clone()),
            Serverbound::PlayerCommand(PlayerCommand {
                entity_id: VarInt(1),
                action: VarInt(player_command_action::START_SPRINTING),
                data: VarInt(0),
            }),
            Serverbound::PlayerInput(PlayerInput {
                flags: input_flags::SHIFT | input_flags::FORWARD,
            }),
            Serverbound::PlayerAbilities(ServerboundPlayerAbilities { flags: 2 }),
            Serverbound::Punch(Punch),
            Serverbound::PlayerLoaded(PlayerLoaded),
            Serverbound::ClientTickEnd(ClientTickEnd),
        ];
        for case in cases {
            let bytes = match &case {
                Serverbound::Chat(p) => encode_packet(p),
                Serverbound::ChatAck(p) => encode_packet(p),
                Serverbound::ChatCommandSigned(p) => encode_packet(p),
                Serverbound::PlayerCommand(p) => encode_packet(p),
                Serverbound::PlayerInput(p) => encode_packet(p),
                Serverbound::PlayerAbilities(p) => encode_packet(p),
                Serverbound::Punch(p) => encode_packet(p),
                Serverbound::PlayerLoaded(p) => encode_packet(p),
                Serverbound::ClientTickEnd(p) => encode_packet(p),
                _ => unreachable!(),
            }
            .unwrap();
            assert_eq!(Serverbound::decode_packet(&bytes).unwrap(), case);
        }
        assert_eq!(encode_packet(&chat).unwrap()[0], 9);
        assert_eq!(encode_packet(&command).unwrap()[0], 8);
        assert_eq!(encode_packet(&Punch).unwrap(), [46]);
        assert!(ServerboundPlayerAbilities { flags: 2 }.is_flying());
        assert!(!ServerboundPlayerAbilities { flags: 4 }.is_flying());
    }

    #[test]
    fn unhandled_serverbound_packets_stay_unknown() {
        // `minecraft:set_test_block` (61) is not modelled yet.
        assert!(matches!(
            Serverbound::decode(sb::SET_TEST_BLOCK, &[1, 2, 3]).unwrap(),
            Serverbound::Unknown(Unknown { id: 61, .. })
        ));
    }

    #[test]
    fn player_info_remove_layout() {
        let id = Uuid::from_u128(1);
        let bytes = encode_packet(&PlayerInfoRemove {
            profile_ids: vec![id],
        })
        .unwrap();
        let mut expected = vec![71, 1];
        expected.extend_from_slice(id.as_bytes());
        assert_eq!(bytes, expected);
    }

    #[test]
    fn tag_queries_and_the_game_rule_screen_round_trip() {
        let block = BlockEntityTagQuery {
            transaction_id: VarInt(3),
            pos: BlockPos::new(1, 64, -2),
        };
        let bytes = encode_packet(&block).unwrap();
        assert_eq!(bytes[0], u8::try_from(sb::BLOCK_ENTITY_TAG_QUERY).unwrap());
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::BlockEntityTagQuery(block)
        );

        let entity = EntityTagQuery {
            transaction_id: VarInt(4),
            entity_id: VarInt(41),
        };
        let bytes = encode_packet(&entity).unwrap();
        assert_eq!(bytes[0], u8::try_from(sb::ENTITY_TAG_QUERY).unwrap());
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::EntityTagQuery(entity)
        );

        let answer = TagQuery {
            transaction_id: VarInt(3),
            tag: Nbt(Some(plank_nbt::Tag::Compound(
                plank_nbt::Compound::new().with("a", 1),
            ))),
        };
        let bytes = encode_packet(&answer).unwrap();
        assert_eq!(bytes[0], u8::try_from(cb::TAG_QUERY).unwrap());
        assert_eq!(decode_exact::<TagQuery>(&bytes[1..]).unwrap(), answer);
        let empty = TagQuery {
            transaction_id: VarInt(3),
            tag: Nbt(None),
        };
        let bytes = encode_packet(&empty).unwrap();
        assert_eq!(decode_exact::<TagQuery>(&bytes[1..]).unwrap(), empty);

        let rules = SetGameRule {
            entries: vec![
                GameRuleEntry {
                    game_rule: Identifier::parse("minecraft:keep_inventory").unwrap(),
                    value: "true".to_owned(),
                },
                GameRuleEntry {
                    game_rule: Identifier::parse("minecraft:random_tick_speed").unwrap(),
                    value: "5".to_owned(),
                },
            ],
        };
        let rules_entries = rules.entries.clone();
        let bytes = encode_packet(&rules).unwrap();
        assert_eq!(bytes[0], u8::try_from(sb::SET_GAME_RULE).unwrap());
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::SetGameRule(rules)
        );

        let values = GameRuleValues {
            values: rules_entries,
        };
        let bytes = encode_packet(&values).unwrap();
        assert_eq!(bytes[0], u8::try_from(cb::GAME_RULE_VALUES).unwrap());
        // The count, then each identifier and value.
        assert_eq!(&bytes[1..3], [2, 24]);
        assert_eq!(&bytes[3..27], b"minecraft:keep_inventory");
        assert_eq!(&bytes[27..32], b"\x04true");
        assert_eq!(decode_exact::<GameRuleValues>(&bytes[1..]).unwrap(), values);
    }
}
