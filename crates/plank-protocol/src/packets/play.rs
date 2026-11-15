//! `play` state: the packets needed to join a world, stay connected and move around.

use plank_types::{BlockPos, GameProfile, Identifier, TextComponent};

use crate::ids::play::{clientbound as cb, serverbound as sb};
use crate::packets::configuration::ClientInformation;
use crate::packets::serverbound_enum;
use crate::types::{BitSet, ByteArray, Nbt, RawBytes, VarInt, VarLong};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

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

/// Spawn information shared by Login and Respawn (`CommonPlayerSpawnInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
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
    /// Start raining.
    pub const START_RAINING: u8 = 1;
    /// Stop raining.
    pub const STOP_RAINING: u8 = 2;
    /// Change game mode (param = mode id).
    pub const CHANGE_GAME_MODE: u8 = 3;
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
    /// Milliseconds until the target diameter is reached.
    pub lerp_time: VarLong,
    /// Maximum diameter (portal teleport bound).
    pub absolute_max_size: VarInt,
    /// Warning distance in blocks.
    pub warning_blocks: VarInt,
    /// Warning time in seconds.
    pub warning_time: VarInt,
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
#[derive(Debug, Clone, PartialEq, Encode, Packet)]
#[packet(id = cb::DISCONNECT)]
pub struct Disconnect {
    /// Disconnect reason.
    pub reason: TextComponent,
}

/// `minecraft:system_chat`.
#[derive(Debug, Clone, PartialEq, Encode, Packet)]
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

/// One entry of [`PlayerInfoUpdate`]. Only the fields of enabled actions are written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerInfoEntry {
    /// Profile (UUID always; name and properties for `ADD_PLAYER`).
    pub profile: GameProfile,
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
                let mut profile = Vec::new();
                entry.profile.encode(&mut profile)?;
                out.extend_from_slice(&profile[16..]);
            }
            if has(a::INITIALIZE_CHAT) {
                false.encode(out)?; // no chat session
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

/// `minecraft:custom_payload` (play, serverbound).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CUSTOM_PAYLOAD)]
pub struct ServerboundCustomPayload {
    /// Channel identifier.
    pub channel: Identifier,
    /// Channel data (rest of the packet).
    pub data: RawBytes,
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

/// `minecraft:player_loaded` (empty): the client finished loading the world.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PLAYER_LOADED)]
pub struct PlayerLoaded;

serverbound_enum! {
    /// Serverbound packets of the play state that Plank handles.
    pub enum Serverbound {
        AcceptTeleportation(AcceptTeleportation),
        ChunkBatchReceived(ChunkBatchReceived),
        ClientTickEnd(ClientTickEnd),
        ClientInformation(ClientInformationPacket),
        CustomPayload(ServerboundCustomPayload),
        KeepAlive(KeepAliveResponse),
        MovePlayerPos(MovePlayerPos),
        MovePlayerPosRot(MovePlayerPosRot),
        MovePlayerRot(MovePlayerRot),
        MovePlayerStatusOnly(MovePlayerStatusOnly),
        PlayerLoaded(PlayerLoaded),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_exact, encode_packet};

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
                game_mode: 0,
                listed: true,
                latency: 0,
                display_name: None,
                list_order: 0,
                show_hat: true,
            }],
        };
        let bytes = encode_packet(&packet).unwrap();
        let mut expected = vec![71, 0b1001, 1];
        expected.extend_from_slice(GameProfile::offline("Steve").id.as_bytes());
        expected.extend_from_slice(&[5, b'S', b't', b'e', b'v', b'e', 0, 1]);
        assert_eq!(bytes, expected);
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
}
