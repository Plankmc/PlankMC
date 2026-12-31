//! A joined player: connection, position, chunk view, keep-alive and teleport state, and the
//! stored values that are written back when the player is saved (R64).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use plank_data::registry::synced_registry;
use plank_nbt::Compound;
use plank_ports::{
    ClientSink, ConnectionId, JoinRequest, LevelId, Outbound, PlayerFields, PlayerSave,
    StoredAbilities,
};
use plank_protocol::packets::play::command::{EntityEvent, entity_event};
use plank_protocol::packets::play::{
    self, ChangeDifficulty, ChunkBatchFinished, ChunkBatchStart, GameEvent, GlobalPos, Login,
    PlayerAbilities, PlayerInfoEntry, PlayerInfoUpdate, SetChunkCacheCenter, SetHeldSlot,
    SpawnInfo, game_event,
};
use plank_protocol::types::VarInt;
use plank_protocol::{Encode, Packet, encode_packet};
use plank_types::log_line;
use plank_types::{
    BlockPos, ChunkPos, GameMode, GameProfile, Identifier, TextComponent, Vec3, log_text,
};
use tracing::{debug, trace, warn};
use uuid::Uuid;

/// Vanilla `BiomeManager.obfuscateSeed`, the hashed seed of the login packet (M9b D7 moved it
/// to the domain, where the biome zoom reads it too).
pub use plank_game::environment::biome_zoom::hashed_seed;

use super::chat::{ChatState, ChatVisibility};
use super::chunk_packet::{encode_chunk, excess_block_entities};
use super::chunk_view::{ChunkTracker, ViewArea};
use super::chunks::ChunkManager;
use super::commands::throttle::TickThrottler;
use super::inventory::InventoryState;
use super::player_data::{PlayerPersistence, PlayerSpawn, abilities_flags};
use super::secure_chat::PlayerChatState;
use super::world::World;
use crate::ServerSettings;

/// The spectator camera.
mod camera;
mod movement;
pub(in crate::game) use movement::MoveLevel;
// M10 (design D45): the player's living tick, falls, item use, experience, death and respawn.
mod death;
// M12 (T2): changing level, the API cross-level `/tp` and the portals call.
mod dimension;
mod document;
#[cfg(test)]
pub(in crate::game) use document::document_builds;
mod experience;
mod fall;
pub(in crate::game) mod first_spawn;
mod flags;
mod gliding;
pub(in crate::game) mod living;
mod pearls;
mod respawn;
mod respawn_hold;
mod rest;
mod sleep;
mod using;

use movement::Movement;
pub(in crate::game) use sleep::{StandUp, finish_wake, stand_up};

pub(in crate::game) use dimension::QueuedLevelWork;
#[allow(
    unused_imports,
    reason = "M12: the API cross-level `/tp` and the portals call"
)]
pub(in crate::game) use dimension::{AfterTransition, LevelChange, LevelTransition};
pub(in crate::game) use respawn_hold::{HeldWalk, RespawnReadiness};

/// Vanilla's keep-alive interval; a missing reply by the next interval is a timeout.
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// Paper's `KEEPALIVE_LIMIT` (its `paper.playerconnection.keepalive` setting, 30 seconds by
/// default): how long a pending keep-alive reply may take.
const KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(30);
/// `game_event` `WIN_GAME`: the client shows the end credits.
const WIN_GAME: u8 = 4;
/// Smallest view distance vanilla uses for chunk tracking.
const MIN_VIEW_DISTANCE: u8 = 2;

/// What a player waiting for its exit from the end keeps for later.
struct ExitWait {
    cooldown: i32,
    seen: Vec<i32>,
}

/// One player in the game.
#[allow(clippy::struct_excessive_bools)] // independent connection and stored flags
pub(crate) struct Player {
    connection: ConnectionId,
    entity_id: i32,
    profile: GameProfile,
    sink: Box<dyn ClientSink>,
    game_mode: GameMode,
    /// The previous game mode (`previousPlayerGameType`), `None` when never set.
    previous_game_mode: Option<GameMode>,
    /// The abilities, already adjusted to the game mode (`GameType.updatePlayerAbilities`).
    abilities: StoredAbilities,
    /// Inventory, ender chest and menus (M7 W3-I); the selected hotbar slot lives here.
    inventory: InventoryState,
    /// Recipe book, unlocks and crafting tables (M7 W4-N).
    recipes: super::recipes::PlayerRecipes,
    /// Where the player last died, sent in `Login` and kept for the save (via `raw`).
    last_death: Option<(String, [i32; 3])>,
    /// Ticks before the player can use a portal again, sent in `Login` and saved
    /// (`PortalCooldown`).
    portal_cooldown: i32,
    /// The portal the player is in (`portalProcess`, M12 Q2; not saved).
    portal: Option<plank_game::fire::portal::process::PortalProcess>,
    /// The entity id this player rides (M11d SK-R link state), `None` when standing. Not
    /// saved here: clearing on unload and the `RootVehicle` lifecycle are later slices.
    vehicle: Option<i32>,
    /// The movement keys of the last player-input packet (M11d SK-R: the rider input a
    /// ridden mob reads). Not saved.
    ride_input: plank_game::entity::riding::RideInput,
    /// `boardingCooldown`: ticks left before the player may board a vehicle
    /// without force again (60 after leaving one). Not saved.
    boarding_cooldown: i32,
    /// The `RootVehicle` compound read from the player data at join and written back at
    /// logout (M11d SK-R3): `Attach` is the directly ridden UUID and `Entity` the root stack.
    /// Taken by the join restore.
    root_vehicle: Option<Compound>,
    /// The command scoreboard tags (`Tags`, `/tag`): read from the stored data at join
    /// and written back at save, capped at the official per-entity limit.
    tags: Vec<String>,
    /// The entity flags and the other values of the player's file that act on the player.
    flags: flags::EntityFlags,
    /// The entities riding the shoulders (`ShoulderEntityLeft`/`ShoulderEntityRight`, M11d
    /// PR), read from the stored data at join and written back at save. Each side is a saved
    /// entity compound (empty: none).
    shoulders: plank_game::entity::mob::shoulder::ShoulderData,
    /// The game time the last shoulder entity landed (M11d PR). Not saved: the 20-tick
    /// release grace restarts at every join.
    shoulder_time: i64,
    /// Entities dropped from the shoulders by damage, waiting for the level's tick to
    /// respawn them (M11d PR). Not saved.
    pending_shoulders: Vec<Compound>,
    /// The jump charge (0 to 100) of the last riding-jump command (M11d SK-R's jump bar).
    /// Not saved.
    jump_power: f32,
    /// The bed the player sleeps in (M11d CT), `None` when awake; the cat's goals read it.
    sleeping: Option<plank_game::entity::players::SleepInfo>,
    /// The sleep the player woke from since the cat last read it (M11d CT).
    woke_up: Option<plank_game::entity::players::SleepInfo>,
    /// `Player.sleepCounter`: ticks spent sleeping (clamped at 100), or the countdown after a
    /// wake that was not forced (100 to 110, then 0).
    sleep_counter: i32,
    /// Whether the player saw the end credits (`seenCredits`, M12 Q3; saved).
    seen_credits: bool,
    /// Whether the player is watching the end credits (`wonGame`, M12 Q3): out of its level
    /// until the client asks to respawn.
    won_game: bool,
    /// Set while the exit from the end waits for chunks (`respawn_hold`).
    awaiting_exit: Option<ExitWait>,
    /// The entity the spectator camera watches (`ServerPlayer.camera`); `None` is the
    /// player itself. Not saved.
    camera: Option<i32>,
    /// Whether the player joined dead (saved with no health): they stay dead until they
    /// respawn, and a save meanwhile keeps the death state.
    saved_dead: bool,
    /// Paper's `keepLevel`, decided at the death and saved with the player as
    /// `bukkit.keepLevel`: the respawn keeps the experience level.
    keep_level: bool,
    /// The inventory dropped at the last death: the respawn forgets what was worn.
    inventory_dropped: bool,
    /// Whether the player's data may be written back (`ReadOnly` for a refused file, R61).
    persistence: PlayerPersistence,
    /// The document loaded for this player, handed back on save so every key Plank does not
    /// own survives (R64).
    raw: Option<Arc<Compound>>,
    /// When the player logged in, in milliseconds since the Unix epoch (`Paper.LastLogin`).
    login_ms: i64,
    /// When the player last did something counted as an action, in epoch milliseconds
    /// (`ServerPlayer.lastActionTime`, the idle kick's clock).
    last_action_ms: i64,
    /// The level the player is in (M12; `game::levels`).
    level: LevelId,
    pos: Vec3,
    yaw: f32,
    pitch: f32,
    on_ground: bool,
    client_view_distance: u8,
    /// Movement validation and teleport state (see [`movement`]).
    movement: Movement,
    keep_alive_pending: Option<i64>,
    keep_alive_sent: Instant,
    latency_ms: i32,
    /// The client's socket address, for the spawn log line.
    address: Option<SocketAddr>,
    /// Displayed skin parts from client information (bit 0x40 is the hat layer).
    skin_parts: u8,
    /// The client's "Allow Server Listings" choice from its client information; without
    /// client information it is vanilla's `ClientInformation.createDefault` value (off).
    allows_listing: bool,
    /// Chat visibility and the per-receiver chat index (`game::chat`).
    chat: ChatState,
    /// Vanilla's chat spam counter (`chatSpamThrottler`).
    chat_spam: TickThrottler,
    /// Signed chat: profile-key session, decoder, last-seen window and signature cache.
    signed_chat: PlayerChatState,
    chunks: ChunkTracker,
    /// The chunk the player's load tickets are centred on (see [`Player::take_moved_chunk`]).
    ticket_chunk: ChunkPos,
    loaded: bool,
    disconnected: bool,
    /// The server kicked the player (the leave line differs).
    kicked: bool,
    /// The English reason of the kick that closed the connection.
    kick_reason: Option<String>,
    // --- Entity tracking state (M4 W1-A) ---
    /// Main hand from the client information: 0 left, 1 right (synched data index 15).
    main_hand: i32,
    /// The living state (M10 D22), loaded from the player's file and saved back.
    living: plank_game::living::LivingState,
    /// The live scoreboard criteria values last written for this player
    /// (`ServerPlayer.lastRecorded*`).
    recorded_criteria: super::scoreboard::RecordedCriteria,
    /// The ender pearls the player owns (M10b B22, `player/pearls.rs`).
    pearls: pearls::PlayerPearls,
    /// The time since rest (M11c1 PH, decision L4; `player/rest.rs`).
    rest: rest::PlayerRest,
    /// The warden spawn tracker (M11c2 SC): saved under `warden_spawn_tracker` in the
    /// player's document and ticked every tick, as `ServerPlayer` does.
    warden_tracker: plank_game::blocks::sculk::warden::WardenTracker,
    /// The statistics (`ServerStatsCounter`).
    stats: super::stats::PlayerStats,
    /// The advancement progress (`PlayerAdvancements`).
    advancements: super::advancements::PlayerAdvancements,
    /// Advancement chat messages waiting for the game loop to broadcast them.
    advancement_messages: Vec<plank_types::TextComponent>,
    /// The last packets sent to this player, for a join-loop report (`game::join_guard`).
    recent_packets: super::join_guard::PacketRing,
    /// Paper's `lastBookTick`: the tick of the last `edit_book` that passed the speed
    /// check, starting at the tick the player joined in. Not saved.
    book_tick: u64,
}

impl Player {
    /// A player placed where `spawn` says (the result of
    /// [`resolve_spawn`](super::player_data::resolve_spawn) on their stored data).
    #[allow(
        clippy::too_many_lines,
        reason = "one field per line in the player's constructor"
    )]
    pub fn new(
        request: JoinRequest,
        entity_id: i32,
        spawn: PlayerSpawn,
        now: Instant,
        tick: u64,
        chat_spam_threshold_seconds: i32,
    ) -> Self {
        let pos = spawn.pos;
        let client_view_distance = request
            .client_info
            .as_ref()
            .and_then(|info| u8::try_from(info.view_distance).ok())
            .unwrap_or(u8::MAX);
        // Without client information vanilla uses `ClientInformation.createDefault()`: no
        // skin parts shown and full chat visibility.
        let skin_parts = request
            .client_info
            .as_ref()
            .map_or(0, |info| info.skin_parts);
        let allows_listing = request
            .client_info
            .as_ref()
            .is_some_and(|info| info.allows_listing);
        let chat = ChatState::new(
            request
                .client_info
                .as_ref()
                .map_or(ChatVisibility::Full, |info| {
                    ChatVisibility::from_id(info.chat_visibility.0)
                }),
        );
        // Vanilla's `ClientInformation.createDefault` is right-handed (M4 W1-A).
        let main_hand = request
            .client_info
            .as_ref()
            .map_or(1, |info| info.main_hand.0);
        // Drop velocities only need a per-player random source.
        let (high, low) = request.profile.id.as_u64_pair();
        let seed = high ^ low ^ u64::from(entity_id.cast_unsigned());
        let recipes = super::recipes::PlayerRecipes::load(
            spawn
                .raw
                .as_deref()
                .and_then(|raw| raw.compound("recipeBook")),
            &request.profile.name,
        );
        // M11c2 SC: the warden spawn tracker saved in the player's document.
        let warden_tracker = spawn.raw.as_deref().map_or_else(
            plank_game::blocks::sculk::warden::WardenTracker::default,
            plank_game::blocks::sculk::warden::WardenTracker::load,
        );
        // `LivingEntity.readAdditionalSaveData`: the saved bed, believed near the saved
        // position only (Paper). The join wakes the player at once
        // ([`ServerState::wake_loaded_player`]).
        let sleeping = sleep_info(spawn.raw.as_deref()).filter(|sleep| {
            let (x, y, z) = (
                spawn.pos.x - f64::from(sleep.pos.x),
                spawn.pos.y - f64::from(sleep.pos.y),
                spawn.pos.z - f64::from(sleep.pos.z),
            );
            x * x + y * y + z * z < plank_game::entity::mob::nbt::MAX_SLEEPING_DISTANCE_SQR
        });
        // A player from disk went through `Entity.load`: `needsSync` is set and the stored
        // motion becomes the body's (a fresh one is not loaded).
        let loaded = spawn.raw.is_some();
        let saved_motion = spawn.motion;
        // `Player.readAdditionalSaveData`: the counter runs on after the join's wake.
        let sleep_counter = spawn
            .raw
            .as_deref()
            .and_then(|raw| raw.short("SleepTimer"))
            .map_or(0, i32::from);
        let mut player = Self {
            connection: request.connection,
            entity_id,
            profile: request.profile,
            sink: request.sink,
            level: spawn.level,
            game_mode: spawn.game_mode,
            previous_game_mode: spawn.previous_game_mode,
            abilities: spawn.abilities,
            inventory: {
                let mut items = spawn.items;
                items.inventory.set_selected(spawn.selected_slot);
                let mut inventory = InventoryState::new(items, seed);
                recipes.attach(&mut inventory);
                inventory
            },
            recipes,
            last_death: spawn.last_death,
            portal_cooldown: spawn.portal_cooldown,
            portal: None,
            vehicle: None,
            ride_input: plank_game::entity::riding::RideInput::default(),
            boarding_cooldown: 0,
            // Read before `raw` moves into its field below.
            root_vehicle: spawn
                .raw
                .as_deref()
                .and_then(|raw| raw.compound("RootVehicle"))
                .cloned(),
            tags: player_tags(spawn.raw.as_deref()),
            flags: spawn
                .raw
                .as_deref()
                .map_or_default(flags::EntityFlags::load),
            shoulders: shoulder_data(spawn.raw.as_deref()),
            shoulder_time: 0,
            pending_shoulders: Vec::new(),
            jump_power: 0.0,
            sleeping,
            woke_up: None,
            sleep_counter,
            seen_credits: spawn
                .raw
                .as_deref()
                .and_then(|raw| raw.boolean("seenCredits"))
                .unwrap_or(false),
            won_game: false,
            awaiting_exit: None,
            camera: None,
            saved_dead: spawn.saved_dead,
            keep_level: false,
            inventory_dropped: false,
            persistence: spawn.persistence,
            raw: spawn.raw,
            login_ms: spawn.login_ms,
            last_action_ms: super::now_ms(),
            pos,
            yaw: spawn.yaw,
            pitch: spawn.pitch,
            on_ground: spawn.on_ground,
            client_view_distance,
            movement: Movement::new(pos),
            keep_alive_pending: None,
            keep_alive_sent: now,
            latency_ms: request.latency_ms,
            address: request.address,
            skin_parts,
            allows_listing,
            chat,
            chat_spam: TickThrottler::chat(chat_spam_threshold_seconds),
            signed_chat: PlayerChatState::default(),
            // Replaced in `send_join_sequence` once the server view distance is known.
            chunks: ChunkTracker::new(ViewArea {
                center: chunk_of(pos),
                radius: 0,
            }),
            ticket_chunk: chunk_of(pos),
            loaded: false,
            disconnected: false,
            kicked: false,
            kick_reason: None,
            main_hand,
            living: plank_game::living::LivingState::new_player(),
            recorded_criteria: super::scoreboard::RecordedCriteria::default(),
            pearls: pearls::PlayerPearls::default(),
            rest: rest::PlayerRest::seeded(spawn.time_since_rest),
            warden_tracker,
            stats: {
                let mut stats = super::stats::PlayerStats::load(spawn.stats_json.as_deref());
                // `PlayerList.placeNewPlayer` marks every statistic dirty.
                stats.mark_all_dirty();
                stats
            },
            advancements: super::advancements::PlayerAdvancements::load(
                spawn.advancements_json.as_deref(),
            ),
            advancement_messages: Vec::new(),
            recent_packets: super::join_guard::PacketRing::default(),
            book_tick: tick,
        };
        if loaded {
            player.movement.vitals.body.needs_sync = true;
            player.movement.vitals.body.motion =
                Vec3::new(saved_motion[0], saved_motion[1], saved_motion[2]);
        }
        if player.saved_dead {
            // `markClientUnloadedAfterDeath`: a player who joined dead waits on the death
            // screen until it respawns.
            player.movement.mark_unloaded_after_death();
        }
        player
    }

    /// The last packets sent to this player, oldest first (`game::join_guard`).
    pub(super) fn recent_packets(&self) -> &super::join_guard::PacketRing {
        &self.recent_packets
    }

    /// Paper's `lastBookTick` (the last accepted `edit_book`, or the join tick).
    pub(in crate::game) fn book_tick(&self) -> u64 {
        self.book_tick
    }

    /// Sets Paper's `lastBookTick`.
    pub(in crate::game) fn set_book_tick(&mut self, tick: u64) {
        self.book_tick = tick;
    }

    /// When this session joined, in milliseconds since the Unix epoch (`Paper.LastLogin`).
    pub(in crate::game) fn login_ms(&self) -> i64 {
        self.login_ms
    }

    /// When the player last acted (`getLastActionTime`, epoch milliseconds).
    pub(in crate::game) fn last_action_ms(&self) -> i64 {
        self.last_action_ms
    }

    /// `tickCount` (tests of the common tick).
    #[cfg(test)]
    pub(in crate::game) fn tick_count(&self) -> i32 {
        self.movement.vitals.body.tick_count
    }

    /// `resetLastActionTime`.
    pub(in crate::game) fn reset_last_action(&mut self, now_ms: i64) {
        self.last_action_ms = now_ms;
    }

    /// Sets the last-action clock (tests for the idle kick).
    #[cfg(test)]
    pub(in crate::game) fn set_last_action_ms(&mut self, ms: i64) {
        self.last_action_ms = ms;
    }

    /// The warden spawn tracker (M11c2 SC).
    pub fn warden_tracker(&self) -> plank_game::blocks::sculk::warden::WardenTracker {
        self.warden_tracker
    }

    /// Sets the warden spawn tracker (M11c2 SC).
    pub fn set_warden_tracker(
        &mut self,
        tracker: plank_game::blocks::sculk::warden::WardenTracker,
    ) {
        self.warden_tracker = tracker;
    }

    /// The living state (M10 D22).
    pub fn living(&self) -> &plank_game::living::LivingState {
        &self.living
    }

    /// The living state, mutable (M10 D22).
    /// The live criteria values last written for this player
    /// (`ServerPlayer.lastRecorded*`).
    pub fn recorded_criteria_mut(&mut self) -> &mut super::scoreboard::RecordedCriteria {
        &mut self.recorded_criteria
    }

    pub fn living_mut(&mut self) -> &mut plank_game::living::LivingState {
        &mut self.living
    }

    pub fn name(&self) -> &str {
        &self.profile.name
    }

    pub fn uuid(&self) -> Uuid {
        self.profile.id
    }

    /// The login profile (`gameProfile`).
    pub fn game_profile(&self) -> &GameProfile {
        &self.profile
    }

    /// `Stats.TIME_SINCE_REST` in ticks (M11c1 PH).
    pub(in crate::game) fn time_since_rest(&self) -> i32 {
        self.rest.ticks()
    }

    pub fn pos(&self) -> Vec3 {
        self.pos
    }

    pub fn entity_id(&self) -> i32 {
        self.entity_id
    }

    /// The entity id this player rides (M11d SK-R), if any.
    pub(crate) fn vehicle(&self) -> Option<i32> {
        self.vehicle
    }

    /// Sets the entity id this player rides (M11d SK-R). Only the link state changes: no
    /// packet, tracking or world effect.
    pub(crate) fn set_vehicle(&mut self, vehicle: Option<i32>) {
        self.vehicle = vehicle;
    }

    /// The movement keys of the last player-input packet (M11d SK-R).
    pub(crate) fn ride_input(&self) -> plank_game::entity::riding::RideInput {
        self.ride_input
    }

    /// Stores the movement keys of a player-input packet (M11d SK-R). State only: the
    /// ridden mob reads them on its next travel.
    pub(crate) fn set_ride_input(&mut self, input: plank_game::entity::riding::RideInput) {
        self.ride_input = input;
    }

    /// The boarding cooldown left (`Entity.boardingCooldown`).
    pub(crate) fn boarding_cooldown(&self) -> i32 {
        self.boarding_cooldown
    }

    /// Sets the boarding cooldown (`Entity.removePassenger` sets 60 on the
    /// dismounted rider, players included).
    pub(crate) fn set_boarding_cooldown(&mut self, ticks: i32) {
        self.boarding_cooldown = ticks;
    }

    /// Takes the saved `RootVehicle` compound: the join restore reads it once.
    pub(crate) fn take_root_vehicle(&mut self) -> Option<Compound> {
        self.root_vehicle.take()
    }

    /// Stores the `RootVehicle` compound to write at the next save (M11d SK-R3).
    pub(crate) fn set_root_vehicle(&mut self, root_vehicle: Option<Compound>) {
        self.root_vehicle = root_vehicle;
    }

    /// The entities on the shoulders (M11d PR), left and right.
    pub(crate) fn shoulders(&self) -> &plank_game::entity::mob::shoulder::ShoulderData {
        &self.shoulders
    }

    /// Replaces the shoulder entities (M11d PR); the save writes them back.
    pub(crate) fn set_shoulders(
        &mut self,
        shoulders: plank_game::entity::mob::shoulder::ShoulderData,
    ) {
        self.shoulders = shoulders;
    }

    /// The game time of the last shoulder landing (M11d PR).
    pub(crate) fn shoulder_time(&self) -> i64 {
        self.shoulder_time
    }

    /// Stamps the last shoulder landing (M11d PR).
    pub(crate) fn set_shoulder_time(&mut self, time: i64) {
        self.shoulder_time = time;
    }

    /// Queues an entity compound dropped from a shoulder, for the level tick to respawn
    /// (M11d PR).
    pub(crate) fn push_pending_shoulder(&mut self, tag: Compound) {
        if !tag.is_empty() {
            self.pending_shoulders.push(tag);
        }
    }

    /// Takes the shoulder entities waiting to respawn (M11d PR).
    pub(crate) fn take_pending_shoulders(&mut self) -> Vec<Compound> {
        std::mem::take(&mut self.pending_shoulders)
    }

    /// The jump charge (0 to 100) of the last riding-jump command (M11d SK-R).
    pub(crate) fn jump_power(&self) -> f32 {
        self.jump_power
    }

    /// Stores the jump charge (0 clears it).
    pub(crate) fn set_jump_power(&mut self, power: f32) {
        self.jump_power = power;
    }

    /// The bed the player sleeps in (M11d CT), `None` when awake.
    pub(crate) fn sleeping(&self) -> Option<plank_game::entity::players::SleepInfo> {
        self.sleeping
    }

    /// Puts the player to sleep in `sleep`, or wakes it with `None`.
    pub(crate) fn set_sleeping(&mut self, sleep: Option<plank_game::entity::players::SleepInfo>) {
        self.sleeping = sleep;
    }

    /// The sleep timer of the player's current sleep (`SleepInfo.timer`, the cat reads it).
    pub(crate) fn set_sleep_timer(&mut self, timer: i32) {
        if let Some(sleep) = &mut self.sleeping {
            sleep.timer = timer;
        }
    }

    /// `Player.sleepCounter`.
    pub(crate) fn sleep_counter(&self) -> i32 {
        self.sleep_counter
    }

    /// Sets `Player.sleepCounter`.
    pub(crate) fn set_sleep_counter(&mut self, counter: i32) {
        self.sleep_counter = counter;
    }

    /// Writes `sleeping_pos` into a saved document (`LivingEntity.addAdditionalSaveData`):
    /// the bed while sleeping, nothing otherwise (a stale key from an earlier save goes),
    /// and the sleep counter.
    pub(crate) fn write_sleeping(&self, doc: &mut Compound) {
        for legacy in ["SleepingX", "SleepingY", "SleepingZ"] {
            doc.remove(legacy);
        }
        if let Some(sleep) = self.sleeping {
            let pos = vec![sleep.pos.x, sleep.pos.y, sleep.pos.z];
            doc.insert("sleeping_pos", plank_nbt::Tag::IntArray(pos));
        } else {
            doc.remove("sleeping_pos");
        }
        let counter = i16::try_from(self.sleep_counter).unwrap_or(i16::MAX);
        doc.insert("SleepTimer", counter);
    }

    /// Wakes the player up: its sleep becomes the wake-up notification the cat reads
    /// (M11d CT).
    pub(crate) fn wake_up(&mut self) {
        if let Some(sleep) = self.sleeping.take() {
            self.woke_up = Some(sleep);
        }
    }

    /// Takes the wake-up notification (M11d CT).
    pub(crate) fn take_wake_up(&mut self) -> Option<plank_game::entity::players::SleepInfo> {
        self.woke_up.take()
    }

    /// The level the player is in.
    pub fn level(&self) -> LevelId {
        self.level
    }

    /// The client's socket address (`None` for in-memory test clients).
    pub fn address(&self) -> Option<SocketAddr> {
        self.address
    }

    /// The latest keep-alive latency estimate in milliseconds.
    pub fn latency_ms(&self) -> i32 {
        self.latency_ms
    }

    /// Whether the hat layer is shown (`PlayerModelPart.HAT`, bit 0x40), the tab list's hat.
    pub fn show_hat(&self) -> bool {
        self.skin_parts & 0x40 != 0
    }

    pub fn chat(&self) -> &ChatState {
        &self.chat
    }

    pub fn chat_mut(&mut self) -> &mut ChatState {
        &mut self.chat
    }

    /// Vanilla's chat spam throttler.
    pub fn chat_spam_mut(&mut self) -> &mut TickThrottler {
        &mut self.chat_spam
    }

    /// Signed chat state (session, decoder, acknowledgements, cache).
    pub fn signed_chat(&self) -> &PlayerChatState {
        &self.signed_chat
    }

    /// Mutable signed chat state.
    pub fn signed_chat_mut(&mut self) -> &mut PlayerChatState {
        &mut self.signed_chat
    }

    pub fn is_disconnected(&self) -> bool {
        self.disconnected
    }

    /// The English reason of the kick that closed the connection, if a kick did.
    pub(in crate::game) fn kick_reason(&self) -> Option<&str> {
        self.kick_reason.as_deref()
    }

    /// Whether the server kicked the player.
    pub(in crate::game) fn was_kicked(&self) -> bool {
        self.kicked
    }

    /// Sets the disconnected mark and returns what it was, for work that has to treat a
    /// leaving player as present.
    pub(in crate::game) fn swap_disconnected(&mut self, disconnected: bool) -> bool {
        std::mem::replace(&mut self.disconnected, disconnected)
    }

    /// Whether the exit from the end waits for chunks.
    pub(in crate::game) fn awaiting_exit(&self) -> bool {
        self.awaiting_exit.is_some()
    }

    /// The exit from the end starts to wait: the player floats no longer, and its portal
    /// cooldown is put aside, so a quit or a stop now saves a player that the portal takes
    /// again at once. `seen` are the entities its client still shows.
    pub(in crate::game) fn await_exit(&mut self, seen: Vec<i32>) {
        if self.awaiting_exit.is_none() {
            self.awaiting_exit = Some(ExitWait {
                cooldown: std::mem::take(&mut self.portal_cooldown),
                seen,
            });
            self.movement.stop_floating();
        }
    }

    /// The wait is over; the portal cooldown is back. Returns the entities the client still
    /// shows, which it has to be told to remove.
    pub(in crate::game) fn end_exit_wait(&mut self) -> Vec<i32> {
        self.awaiting_exit.take().map_or_else(Vec::new, |wait| {
            self.portal_cooldown = wait.cooldown;
            wait.seen
        })
    }

    /// What the client of a player back in its level may have changed on its own while its
    /// packets were dropped: the inventory, the held slot and the abilities.
    pub(in crate::game) fn resend_after_wait(&mut self) {
        self.send_inventory_menu();
        self.send(&plank_protocol::packets::play::SetHeldSlot {
            slot: VarInt(i32::from(self.inventory.items.selected())),
        });
        self.send_abilities();
    }

    /// The portal cooldown and process (M12 Q2, `game::portal`).
    pub(in crate::game) fn portal_state(
        &mut self,
    ) -> (
        &mut i32,
        &mut Option<plank_game::fire::portal::process::PortalProcess>,
    ) {
        (&mut self.portal_cooldown, &mut self.portal)
    }

    /// The entity flags of the player's file.
    pub(in crate::game) fn flags(&self) -> &flags::EntityFlags {
        &self.flags
    }

    /// `sendPostEffects`: the post-processing effects of the player's file.
    pub(in crate::game) fn send_post_effects(&mut self) {
        let effects = self.flags.post_effects.clone();
        self.send(&plank_protocol::packets::play::PostEffects { effects });
    }

    /// The load joined the player to [`Player::saved_team`].
    pub(in crate::game) fn mark_team_joined(&mut self) {
        self.flags.team_joined = true;
    }

    /// The team a player file names (`Team`), which the load puts the player in.
    pub(in crate::game) fn saved_team(&self) -> Option<&str> {
        self.raw.as_deref().and_then(|raw| raw.string("Team"))
    }

    /// The command scoreboard tags (`Tags`).
    pub(in crate::game) fn tags(&self) -> &[String] {
        &self.tags
    }

    /// The command scoreboard tags (`Tags`), mutably (`/tag`).
    pub(in crate::game) fn tags_mut(&mut self) -> &mut Vec<String> {
        &mut self.tags
    }

    /// Whether the player saw the end credits (`seenCredits`, M12 Q3).
    pub(in crate::game) fn seen_credits(&self) -> bool {
        self.seen_credits
    }

    /// Whether the player is watching the end credits (`wonGame`, M12 Q3).
    pub(in crate::game) fn won_game(&self) -> bool {
        self.won_game
    }

    /// Paper's `disable-end-credits`: `seenCredits` alone, so the exit travels like any
    /// later one and no credits screen shows.
    pub(in crate::game) fn mark_credits_seen(&mut self) {
        self.seen_credits = true;
    }

    /// `showEndCredits`' first time: `wonGame`, `game_event` 4 and `seenCredits`.
    pub(in crate::game) fn start_credits(&mut self) {
        self.won_game = true;
        self.send(&plank_protocol::packets::play::GameEvent {
            event: WIN_GAME,
            param: 0.0,
        });
        self.seen_credits = true;
    }

    /// Whether the player is changing level (`isChangingDimension`, M12 Q3).
    pub(in crate::game) fn is_changing_level(&self) -> bool {
        self.movement.changing_level
    }

    /// Whether the player is invulnerable (`abilities.invulnerable`).
    pub(in crate::game) fn is_invulnerable(&self) -> bool {
        self.abilities.invulnerable
    }

    /// The chunk the player's load tickets are centred on.
    pub fn ticket_chunk(&self) -> ChunkPos {
        self.ticket_chunk
    }

    /// Whether the player's data may be saved (saving goes through
    /// [`Player::save_request`]).
    pub fn persistence(&self) -> PlayerPersistence {
        self.persistence
    }

    /// Whether the player's data was loaded from a stored document (not a fresh player).
    pub fn loaded_from_save(&self) -> bool {
        self.raw.is_some()
    }

    /// The save request for this player (R64), or `None` when their stored file was refused
    /// and must not be written this session (R61).
    ///
    /// The motion and fall distance are the body's and the living state's current values, as
    /// vanilla's `Entity.saveWithoutId` stores them. `world_uuid` is the UUID of the player's
    /// level (Paper's `WorldUUID`).
    pub fn save_request(&self, world_uuid: Option<Uuid>) -> Option<PlayerSave> {
        if self.persistence == PlayerPersistence::ReadOnly {
            return None;
        }
        let mut save = self.document_request(world_uuid);
        save.fields.stats_json = Some(self.stats.save());
        save.fields.advancements_json = Some(self.advancements.save());
        Some(save)
    }

    /// What [`plank_ports::player_document`] builds the player's document from, for a save and
    /// for the commands that read a live player alike. It changes nothing on the player. The
    /// statistics and advancements are files of their own and are not in it.
    pub(in crate::game) fn document_request(&self, world_uuid: Option<Uuid>) -> PlayerSave {
        // M12 Q2: the portal cooldown (`PortalCooldown`) is the player's own; M12 Q3: so is
        // `seenCredits`.
        let raw = self.living_save_raw().map(|raw| {
            let mut doc = Arc::unwrap_or_clone(raw);
            // `Entity.saveWithoutId`: `Tags` only when the set is not empty (both
            // official trees). The loaded document may still hold the list it was
            // saved with, so an empty set removes the key instead of writing `[]`.
            if self.tags.is_empty() {
                doc.remove("Tags");
            } else {
                doc.insert(
                    "Tags",
                    plank_nbt::Tag::List(
                        self.tags
                            .iter()
                            .cloned()
                            .map(plank_nbt::Tag::String)
                            .collect(),
                    ),
                );
            }
            doc.insert("PortalCooldown", self.portal_cooldown);
            doc.insert("seenCredits", self.seen_credits);
            doc.compound_entry("bukkit")
                .insert("keepLevel", self.keep_level);
            self.write_sleeping(&mut doc);
            // M11d SK-R3: the vehicle stack travels with the player data; without one the
            // stale key goes (vanilla rebuilds the document, so it never keeps an old stack).
            match &self.root_vehicle {
                Some(vehicle) => {
                    doc.insert("RootVehicle", vehicle.clone());
                }
                None => {
                    doc.remove("RootVehicle");
                }
            }
            // M11d PR: the shoulder entities, each key only when non-empty.
            for (key, side) in [
                (
                    plank_game::entity::mob::shoulder::LEFT_KEY,
                    &self.shoulders.left,
                ),
                (
                    plank_game::entity::mob::shoulder::RIGHT_KEY,
                    &self.shoulders.right,
                ),
            ] {
                if side.is_empty() {
                    doc.remove(key);
                } else {
                    doc.insert(key, side.clone());
                }
            }
            Arc::new(doc)
        });
        PlayerSave {
            // M10 D22: the living state's keys replace the stored ones.
            raw,
            fields: PlayerFields {
                dimension: self.level,
                pos: [self.pos.x, self.pos.y, self.pos.z],
                rotation: [self.yaw, self.pitch],
                motion: [
                    self.movement.vitals.body.motion.x,
                    self.movement.vitals.body.motion.y,
                    self.movement.vitals.body.motion.z,
                ],
                fall_distance: self.living.fall_distance,
                // `Entity.onGround`: a client's move and the server's travel write the
                // same flag.
                on_ground: self.facts_on_ground(),
                game_type: i32::from(self.game_mode.id()),
                previous_game_type: self.previous_game_mode.map(|mode| i32::from(mode.id())),
                abilities: self.abilities,
                selected_slot: i32::from(self.inventory.items.selected()),
                health_reset: false,
                items: self.inventory.save(&self.profile.name),
                recipe_book: Some(self.recipes.save()),
                stats_json: None,
                advancements_json: None,
            },
            name: self.profile.name.clone(),
            world_uuid,
            login_ms: self.login_ms,
        }
    }

    /// The player's new chunk if they entered another chunk since the last call, so the
    /// caller can move their load tickets (`ChunkManager::move_player`).
    pub fn take_moved_chunk(&mut self) -> Option<ChunkPos> {
        let current = chunk_of(self.pos);
        if current == self.ticket_chunk {
            return None;
        }
        self.ticket_chunk = current;
        Some(current)
    }

    // -----------------------------------------------------------------------------------------
    // Entity tracking accessors (M4 W1-A)
    // -----------------------------------------------------------------------------------------

    pub fn connection_id(&self) -> ConnectionId {
        self.connection
    }

    /// Wrapped yaw in degrees.
    pub fn yaw(&self) -> f32 {
        self.yaw
    }

    /// Wrapped and clamped pitch in degrees.
    pub fn pitch(&self) -> f32 {
        self.pitch
    }

    pub fn on_ground(&self) -> bool {
        self.on_ground
    }

    pub fn game_mode(&self) -> GameMode {
        self.game_mode
    }

    pub fn is_spectator(&self) -> bool {
        self.game_mode == GameMode::Spectator
    }

    /// `abilities.flying` (a flying player does not crouch).
    pub fn is_flying(&self) -> bool {
        self.abilities.flying
    }

    /// The server-side motion of the player's body (`getDeltaMovement`).
    pub(in crate::game) fn body_motion(&self) -> plank_types::Vec3 {
        self.movement.vitals.body.motion
    }

    /// The first half of `ServerPlayer.setGameMode` (`changeGameModeForPlayer`): `false` when
    /// the player already has `mode`; otherwise the mode and the previous mode are stored, the
    /// abilities follow the mode (`GameType.updatePlayerAbilities`) and are sent. The caller
    /// then broadcasts the tab list game mode and calls
    /// [`Player::finish_game_mode_change`].
    ///
    /// Vanilla also stops a creative player flying when ground is within a block below
    /// (`isInRangeOfGround`); Plank has no collisions yet and keeps the flag.
    pub fn change_game_mode(&mut self, mode: GameMode) -> bool {
        if mode == self.game_mode {
            return false;
        }
        self.previous_game_mode = Some(self.game_mode);
        self.game_mode = mode;
        self.abilities = super::player_data::abilities_for(mode, self.abilities);
        self.send_abilities();
        true
    }

    /// The entity the spectator camera watches (`getCamera`); `None` is the player itself.
    pub(in crate::game) fn camera(&self) -> Option<i32> {
        self.camera
    }

    /// `setCamera`'s bookkeeping: records the watched entity (`None` for the player).
    pub(in crate::game) fn set_camera_entity(&mut self, camera: Option<i32>) {
        self.camera = camera;
    }

    /// The rest of `ServerPlayer.setGameMode`: `game_event` `CHANGE_GAME_MODE` with the mode
    /// id, the camera reset when leaving spectator, then the abilities again
    /// (`onUpdateAbilities`).
    pub fn finish_game_mode_change(&mut self) {
        self.send(&GameEvent {
            event: game_event::CHANGE_GAME_MODE,
            param: f32::from(self.game_mode.id()),
        });
        if self.previous_game_mode == Some(GameMode::Spectator)
            && self.game_mode != GameMode::Spectator
        {
            self.reset_camera_to_self();
        }
        self.send_abilities();
    }

    /// `setCamera(this)`: teleport to its own place, then the
    /// `set_camera` packet with its own id — only when another entity was watched.
    pub(in crate::game) fn reset_camera_to_self(&mut self) {
        if self.camera.take().is_some() {
            let pos = self.pos;
            let (yaw, pitch) = (self.yaw, self.pitch);
            self.command_teleport(pos, yaw, pitch, 0);
            self.send(&plank_protocol::packets::play::SetCamera {
                camera_id: VarInt(self.entity_id),
            });
        }
    }

    /// `onUpdateAbilities`: the `player_abilities` packet.
    fn send_abilities(&mut self) {
        self.send(&PlayerAbilities {
            flags: abilities_flags(&self.abilities),
            fly_speed: self.abilities.fly_speed,
            walk_speed: self.abilities.walk_speed,
        });
    }

    // -----------------------------------------------------------------------------------------
    // Items (M7 W3-I)
    // -----------------------------------------------------------------------------------------

    /// Inventory, ender chest and menus.
    pub fn inventory(&self) -> &InventoryState {
        &self.inventory
    }

    /// Inventory, ender chest and menus, mutably.
    pub fn inventory_mut(&mut self) -> &mut InventoryState {
        &mut self.inventory
    }

    /// Recipe book and recipe state (M7 W4-N).
    pub fn recipes(&self) -> &super::recipes::PlayerRecipes {
        &self.recipes
    }

    /// Recipe book and recipe state, mutably.
    pub fn recipes_mut(&mut self) -> &mut super::recipes::PlayerRecipes {
        &mut self.recipes
    }

    /// The statistics.
    pub fn stats(&self) -> &super::stats::PlayerStats {
        &self.stats
    }

    /// The statistics, to award or reset them.
    pub fn stats_mut(&mut self) -> &mut super::stats::PlayerStats {
        &mut self.stats
    }

    /// The advancement progress.
    pub fn advancements(&self) -> &super::advancements::PlayerAdvancements {
        &self.advancements
    }

    /// The advancement progress, to grant or revoke criteria.
    pub fn advancements_mut(&mut self) -> &mut super::advancements::PlayerAdvancements {
        &mut self.advancements
    }

    /// Queues an advancement chat message for the game loop.
    pub fn push_advancement_message(&mut self, message: plank_types::TextComponent) {
        self.advancement_messages.push(message);
    }

    /// Takes the queued advancement chat messages.
    pub fn take_advancement_messages(&mut self) -> Vec<plank_types::TextComponent> {
        std::mem::take(&mut self.advancement_messages)
    }

    /// The inventory stacks an advancement predicate sees (the 41 slots of the player
    /// inventory: hotbar, main inventory, armor and off hand).
    pub fn advancement_inventory(&self) -> Vec<plank_items::ItemStack> {
        (0..super::recipes::WATCHED_SLOTS)
            .map(|slot| self.inventory.items.client_view(slot))
            .collect()
    }

    /// The selected hotbar slot, 0..=8.
    #[cfg(test)]
    pub fn selected_slot(&self) -> u8 {
        self.inventory.items.selected()
    }

    /// The main-hand stack for game rules (a locked stack counts as empty).
    pub fn main_hand_stack(&self) -> plank_items::ItemStack {
        self.inventory.items.main_hand_stack()
    }

    /// Whether a Riptide spin is running (living flag bit 4).
    pub(crate) fn is_auto_spin_attack(&self) -> bool {
        self.living.use_state.flags & plank_game::interaction::shoot::SPIN_FLAG != 0
    }

    /// `Player.getWeaponItem`: the trident of a running Riptide spin, else the main hand.
    pub fn weapon_stack(&self) -> plank_items::ItemStack {
        if self.is_auto_spin_attack() && !self.living.spin_attack_item.is_empty() {
            return self.living.spin_attack_item.clone();
        }
        self.main_hand_stack()
    }

    /// The off-hand stack for game rules (a locked stack counts as empty).
    pub fn off_hand_stack(&self) -> plank_items::ItemStack {
        self.inventory.items.off_hand_stack()
    }

    pub fn skin_parts(&self) -> u8 {
        self.skin_parts
    }

    /// Whether this client's "Allow Server Listings" choice shows its name in the
    /// server-list sample.
    pub fn allows_listing(&self) -> bool {
        self.allows_listing
    }

    pub fn main_hand(&self) -> i32 {
        self.main_hand
    }

    /// Whether the client said it finished loading (`player_loaded`).
    pub fn client_loaded(&self) -> bool {
        self.loaded
    }

    /// The player's chunk view (center and effective view distance).
    pub fn view(&self) -> ViewArea {
        self.chunks.view()
    }

    /// The send view distance its entity visibility is capped by, Moonrise's
    /// `getPlayerViewDistance`: `getSendViewDistance(load, client,
    /// playerSend, worldSend)` with the per-player and per-world send
    /// distances unset (Plank has no such settings) and auto-config on is
    /// `min(load - 1, client + 1)`; with the load distance from the server
    /// settings (`max(tick + 1, view + 1)` where the tick distance never
    /// exceeds the view distance) that is
    /// `min(server view distance clamped to [3, 32], client + 1)`, and a
    /// client that sent no distance (stored 255) gets the server distance.
    /// The server clamp's floor is 3 because Paper's per-world view
    /// distance is itself clamped to at least 3 (`SpigotWorldConfig`
    /// `Math.max(Math.min(viewDistance, 32), 3)`) and the chunk source runs
    /// at that value, so a server configured with 2 still caps visibility
    /// at send 3 here. Chunk sending keeps its own radius (`view_for`: one
    /// more than asked, capped at the configured server distance), so the two
    /// differ only on a server configured below 3.
    pub fn send_view_distance(&self, server_view_distance: i32) -> i32 {
        let server = server_view_distance.clamp(3, 32);
        server.min(i32::from(self.client_view_distance) + 1)
    }

    /// Whether the chunk was sent to this player (entity tracking's chunk condition).
    pub fn is_chunk_sent(&self, pos: ChunkPos) -> bool {
        self.chunks.is_sent(pos)
    }

    // -----------------------------------------------------------------------------------------
    // Sending
    // -----------------------------------------------------------------------------------------

    /// Encodes and queues a packet. Encoding failures are bugs in packet construction; they
    /// are logged and the player is disconnected rather than crashing the server.
    pub fn send<P: Packet + Encode>(&mut self, packet: &P) {
        match encode_packet(packet) {
            Ok(bytes) => {
                self.recent_packets.record_named(P::ID, P::NAME);
                self.send_bytes(&Bytes::from(bytes));
            }
            Err(e) => {
                warn!(
                    "failed to encode {} for {}: {e}",
                    P::NAME,
                    log_text(&self.profile.name)
                );
                // The official `Connection.exceptionCaught`: a first outbound encode
                // fault sends the play disconnect with `disconnect.genericReason`
                // ("Internal Exception: <cause>") before closing the channel.
                self.kick(TextComponent::translatable(
                    "disconnect.genericReason",
                    vec![TextComponent::text(format!("Internal Exception: {e}"))],
                ));
            }
        }
    }

    /// Whether a slot packet of `packet_len` bytes would be queued now.
    pub fn has_room(&self, packet_len: usize) -> bool {
        self.sink.has_room(packet_len)
    }

    /// Queues an already encoded packet (shared broadcasts).
    pub fn send_bytes(&mut self, packet: &Bytes) {
        if self.disconnected {
            return;
        }
        self.recent_packets.record_bytes(packet);
        if self.sink.send(Outbound::Packet(packet.clone())).is_err() {
            debug!(
                "{} (connection {}): connection closed or too slow, removing",
                log_text(&self.profile.name),
                self.connection
            );
            self.disconnected = true;
        }
    }

    pub fn flush(&mut self) {
        if !self.disconnected && self.sink.send(Outbound::Flush).is_err() {
            self.disconnected = true;
        }
    }

    /// Sends a disconnect packet and closes the connection.
    pub fn kick(&mut self, reason: TextComponent) {
        let english = crate::game::commands::render_english(&reason);
        debug!(
            "kicking {}: {}",
            log_text(&self.profile.name),
            log_line(&english)
        );
        // The first reason stands: a connection already closed is not kicked again.
        if !self.disconnected {
            self.kick_reason = Some(english);
        }
        self.send(&play::Disconnect { reason });
        let _ = self.sink.send(Outbound::Close);
        self.disconnected = true;
        self.kicked = true;
    }

    // -----------------------------------------------------------------------------------------
    // Join
    // -----------------------------------------------------------------------------------------

    /// The packets vanilla's `PlayerList.placeNewPlayer` sends, in the same order (the parts
    /// Plank implements so far). Level values come from the running level state, player
    /// values from the player's stored data. The join message, the tab list and window 0's
    /// second send follow from the caller (`ServerState::place_player`), after this sequence,
    /// like Paper.
    ///
    /// `op_level` and `commands` (the encoded `commands` packet for that level) are sent where
    /// vanilla's `sendPlayerPermissionLevel` does: right after the held slot (M6 D5).
    /// `world` is the player's level and `levels` every loaded level, in vanilla's order (the
    /// login's level list, vanilla's `levelKeys`). `channels` is the plugin channels'
    /// `minecraft:register` (ADR 0022), sent right after the login packet when there is one.
    #[allow(
        clippy::too_many_arguments,
        reason = "the values vanilla's join sequence reads from the server, the level and the player list"
    )]
    pub fn send_join_sequence(
        &mut self,
        settings: &ServerSettings,
        world: &World,
        levels: &[LevelId],
        op_level: u8,
        commands: &Bytes,
        enforces_secure_chat: bool,
        channels: Option<&Bytes>,
    ) {
        let level = &world.level_state;
        let dimension_type = synced_registry("minecraft:dimension_type")
            .and_then(|r| r.id_of(world.dimension().name))
            .unwrap_or_default();
        // A stored death location whose dimension is not a valid identifier cannot be sent;
        // vanilla's codec would have dropped it while loading.
        let last_death_location = self.last_death.as_ref().and_then(|(dimension, [x, y, z])| {
            Identifier::parse(dimension)
                .ok()
                .map(|dimension| GlobalPos {
                    dimension,
                    pos: BlockPos::new(*x, *y, *z),
                })
        });

        self.send(&Login {
            entity_id: self.entity_id,
            hardcore: level.hardcore(),
            levels: levels
                .iter()
                .filter_map(|level| level.name())
                .map(id)
                .collect(),
            max_players: VarInt(i32::try_from(settings.max_players).unwrap_or(i32::MAX)),
            view_distance: VarInt(i32::from(settings.view_distance)),
            simulation_distance: VarInt(i32::from(settings.simulation_distance)),
            reduced_debug_info: level.rules().get_bool("reduced_debug_info"),
            show_death_screen: !level.rules().get_bool("immediate_respawn"),
            do_limited_crafting: level.rules().get_bool("limited_crafting"),
            spawn: SpawnInfo {
                dimension_type: VarInt(i32::try_from(dimension_type).unwrap_or_default()),
                dimension: id(world.name()),
                hashed_seed: hashed_seed(level.seed()),
                game_mode: VarInt(i32::from(self.game_mode.id())),
                previous_game_mode: play::OptionalGameMode(
                    self.previous_game_mode.map(GameMode::id),
                ),
                is_debug: world.is_debug(),
                is_flat: world.generator().is_flat(),
                last_death_location,
                portal_cooldown: VarInt(self.portal_cooldown),
                sea_level: VarInt(world.generator().sea_level()),
            },
            online_mode: settings.online_mode,
            enforces_secure_chat,
        });
        // ADR 0022: CraftBukkit's `sendSupportedChannels`, only when a plugin host listens.
        if let Some(channels) = channels {
            self.send_bytes(channels);
        }
        self.send(&ChangeDifficulty {
            difficulty: VarInt(i32::from(level.difficulty().id())),
            locked: level.difficulty_locked(),
        });
        self.send(&PlayerAbilities {
            flags: abilities_flags(&self.abilities),
            fly_speed: self.abilities.fly_speed,
            walk_speed: self.abilities.walk_speed,
        });
        self.send(&SetHeldSlot {
            slot: VarInt(i32::from(self.inventory.items.selected())),
        });
        // M7 W4-N (spike S7): recipes after the held slot, the book after the permission level.
        super::recipes::send_update_recipes(self);
        self.send_permission_level(op_level, commands);
        super::recipes::send_initial_book(self);

        self.teleport_to(self.pos, self.yaw, self.pitch);

        // `PlayerList.sendLevelInfo`.
        self.send(&dimension::border_packet(&world.border()));
        self.send(&level.set_time_packet());
        self.send(&level.spawn_packet());
        for event in level.weather().join_events() {
            self.send(&event);
        }
        self.send(&GameEvent {
            event: game_event::LEVEL_CHUNKS_LOAD_START,
            param: 0.0,
        });
        // `ServerTickRateManager.updateJoiningPlayer`.
        self.send(&world.ticking.state_packet());
        self.send(&world.ticking.step_packet());

        // `ChunkMap.updatePlayerStatus` → tracking view → center; chunks follow in batches.
        let view = self.view_for(settings, chunk_of(self.pos));
        self.chunks = ChunkTracker::new(view);
        self.send(&SetChunkCacheCenter {
            x: VarInt(view.center.x),
            z: VarInt(view.center.z),
        });

        // `initInventoryMenu`: window 0's content (state id 1) and Paper's off-hand slot (2).
        // Paper sends window 0 a second time (state ids 3 and 4, spike S4/S7) after the join
        // message and the tab list: the caller does ([`Player::send_inventory_menu`]).
        self.send_inventory_menu();
    }

    /// `inventoryMenu.sendAllDataToRemote()` with Paper's off-hand slot after it (the join's
    /// `initInventoryMenu`).
    pub fn send_inventory_menu(&mut self) {
        let mut out = plank_game::menu::MenuOutput::default();
        let inv = &mut self.inventory;
        inv.menus.send_inventory_data(&mut inv.items, &mut out);
        super::inventory::send_packets(self, out.packets);
    }

    /// `PlayerList.sendPlayerPermissionLevel`: the entity event `24 + level` on the player's
    /// own entity, then the command tree for that level.
    pub fn send_permission_level(&mut self, op_level: u8, commands: &Bytes) {
        self.send(&EntityEvent {
            entity_id: self.entity_id,
            event: entity_event::permission_level(op_level),
        });
        if !commands.is_empty() {
            self.send_bytes(commands);
        }
    }

    fn view_for(&self, settings: &ServerSettings, center: ChunkPos) -> ViewArea {
        // Paper's automatic client send distance (its default): one chunk more than the
        // client asked for, capped at the server's view distance (vanilla caps the request
        // itself at the server distance, without the plus one).
        let requested = i32::from(self.client_view_distance) + 1;
        let radius = requested.clamp(
            i32::from(MIN_VIEW_DISTANCE),
            i32::from(settings.view_distance.max(MIN_VIEW_DISTANCE)),
        );
        ViewArea { center, radius }
    }

    /// This player's tab list entry with every initializing field.
    pub fn info_entry(&self) -> PlayerInfoEntry {
        PlayerInfoEntry {
            profile: self.profile.clone(),
            chat_session: self.signed_chat.session_data(super::now_ms()).cloned(),
            game_mode: i32::from(self.game_mode.id()),
            listed: true,
            latency: self.latency_ms,
            display_name: None,
            list_order: 0,
            show_hat: self.show_hat(),
        }
    }

    /// `player_info_update` adding this player with all initializing actions.
    pub fn info_packet(&self) -> Bytes {
        encode_packet(&PlayerInfoUpdate {
            actions: 0xFF,
            entries: vec![self.info_entry()],
        })
        .map_or_default(Bytes::from)
    }

    // -----------------------------------------------------------------------------------------
    // Inbound packets
    // -----------------------------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    pub fn handle_packet(
        &mut self,
        packet: play::Serverbound,
        world: &World,
        entities: &plank_game::entity::store::EntityStore,
        settings: &ServerSettings,
    ) {
        use play::Serverbound as S;
        // A kicked player's remaining packets are not handled (the connection is closing).
        if self.disconnected {
            return;
        }
        let chunks = &world.chunks;
        let level = MoveLevel { chunks, entities };
        self.movement.runs_normally = world.ticking.runs_normally;
        // `shouldCheckPlayerMovement` reads the level's rules (M4 D3).
        let rules = world.level_state.rules();
        self.movement.player_movement_check = rules.get_bool("player_movement_check");
        self.movement.elytra_movement_check = rules.get_bool("elytra_movement_check");
        match packet {
            // Movement (see `movement`).
            S::AcceptTeleportation(p) => self.handle_accept_teleport(&p, level, settings),
            S::MovePlayerPos(p) => {
                let pos = Vec3::new(p.x, p.y, p.z);
                self.handle_move(Some(pos), None, p.flags, level, settings);
            }
            S::MovePlayerPosRot(p) => {
                let pos = Vec3::new(p.x, p.y, p.z);
                let rot = Some((p.yaw, p.pitch));
                self.handle_move(Some(pos), rot, p.flags, level, settings);
            }
            S::MovePlayerRot(p) => {
                self.handle_move(None, Some((p.yaw, p.pitch)), p.flags, level, settings);
            }
            S::MovePlayerStatusOnly(p) => self.handle_move(None, None, p.flags, level, settings),
            S::ClientTickEnd(_) => self.handle_client_tick_end(),
            S::PlayerAbilities(p) => self.handle_player_abilities(&p),
            S::ChunkBatchReceived(p) => self.chunks.on_batch_received(p.desired_chunks_per_tick),
            S::KeepAlive(p) => {
                if self.keep_alive_pending == Some(p.id) {
                    self.keep_alive_pending = None;
                    let rtt = i32::try_from(self.keep_alive_sent.elapsed().as_millis())
                        .unwrap_or(i32::MAX);
                    self.latency_ms = (self.latency_ms * 3 + rtt) / 4;
                } else {
                    self.kick(TextComponent::translatable("disconnect.timeout", vec![]));
                }
            }
            S::PlayerLoaded(_) => {
                self.loaded = true;
                self.handle_player_loaded();
            }
            S::ClientInformation(p) => {
                self.client_view_distance =
                    u8::try_from(p.0.view_distance).unwrap_or(MIN_VIEW_DISTANCE);
                // The hat change is broadcast by the caller (`ServerState::handle_packet`).
                self.skin_parts = p.0.skin_parts;
                self.allows_listing = p.0.allows_listing;
                self.chat
                    .set_visibility(ChatVisibility::from_id(p.0.chat_visibility.0));
                self.main_hand = p.0.main_hand.0; // synched data 15 (M4 W1-A)
                let view = self.view_for(settings, self.chunks.view().center);
                self.apply_view(view);
            }
            // M9 D30 and ADR 0022: debug subscriptions and plugin messages are handled by the
            // game state before the player; so are the refused configuration acknowledgement
            // and cookie response.
            S::CustomPayload(_)
            | S::DebugSubscriptionRequest(_)
            | S::ConfigurationAcknowledged(_)
            | S::CookieResponse(_) => {}
            // Chat, commands and suggestions are dispatched by the game loop, which owns the
            // player map and ports. Never `Debug`-print the signed packets: they carry
            // signatures and session keys.
            S::Chat(_)
            | S::ChatAck(_)
            | S::ChatSessionUpdate(_)
            | S::ChatCommand(_)
            | S::ChatCommandSigned(_)
            | S::CommandSuggestion(_) => {
                trace!(
                    "{}: chat or command packet handled by the game loop",
                    log_text(&self.profile.name)
                );
            }
            ignored @ (S::PlayerCommand(_)
            | S::PlayerInput(_)
            | S::MoveVehicle(_)
            | S::Punch(_)) => {
                trace!("{}: ignoring {ignored:?}", log_text(&self.profile.name));
            }
            // Combat and respawn packets are dispatched by the game loop (M10).
            S::Attack(_)
            | S::Interact(_)
            | S::SpectatorAction(_)
            | S::ClientCommand(_)
            | S::PaddleBoat(_)
            | S::ChangeDifficulty(_)
            | S::ChangeGameMode(_)
            | S::LockDifficulty(_)
            | S::SeenAdvancements(_)
            | S::PingRequest(_)
            | S::TeleportToEntity(_) => {
                trace!(
                    "{}: combat packet handled by the game loop",
                    log_text(&self.profile.name)
                );
            }
            // Inventory packets are dispatched by the game loop (`game::inventory`), which
            // also owns the world outbox their drops go to.
            S::BundleItemSelected(_)
            | S::ContainerClick(_)
            | S::ContainerClose(_)
            | S::PickItemFromBlock(_)
            | S::PickItemFromEntity(_)
            | S::SetCarriedItem(_)
            | S::SetCreativeModeSlot(_) => {
                trace!(
                    "{}: inventory packet handled by the game loop",
                    log_text(&self.profile.name)
                );
            }
            // Digging, block use, sign text and the recipe book are dispatched by the game loop
            // (`game::interaction`, `game::recipes`), which owns the world and menus they change.
            S::PlaceRecipe(_)
            | S::PlayerAction(_)
            | S::RecipeBookChangeSettings(_)
            | S::RecipeBookSeenRecipe(_)
            | S::SignUpdate(_)
            | S::SetCommandBlock(_)
            | S::SetCommandMinecart(_)
            | S::EditBook(_)
            | S::UseItem(_)
            | S::UseItemOn(_)
            | S::BlockEntityTagQuery(_)
            | S::EntityTagQuery(_)
            | S::SetGameRule(_)
            | S::JigsawGenerate(_)
            | S::SetJigsawBlock(_)
            | S::SetStructureBlock(_) => {
                trace!(
                    "{}: packet handled by the game loop",
                    log_text(&self.profile.name)
                );
            }
            // Menu buttons (the lectern's, M9b D35), the crafter's slot toggles (M9 R8) and
            // the merchant screen's selection (M11e ME, handled by the game state) are
            // handled by the game state; other button menus (enchanting, stonecutter, loom)
            // do not exist yet (M7 D22).
            ignored @ (S::ContainerButtonClick(_)
            | S::ContainerSlotStateChanged(_)
            | S::SelectTrade(_)
            | S::RenameItem(_)
            | S::SetBeacon(_)) => {
                trace!("{}: ignoring {ignored:?}", log_text(&self.profile.name));
            }
            S::CustomClickAction(action) => {
                debug!(
                    "Received custom click action {} with payload {:?}",
                    action.id,
                    action.payload.as_ref()
                );
            }
            // Resource pack answers are handled by the game loop (a declined required pack
            // disconnects there, before any per-player handling).
            S::ResourcePack(_) => {
                trace!(
                    "{}: resource pack answer handled by the game loop",
                    log_text(&self.profile.name)
                );
            }
            S::Unknown(p) => trace!(
                "{}: ignoring play packet {:#04x}",
                log_text(&self.profile.name),
                p.id
            ),
        }
    }

    fn apply_view(&mut self, view: ViewArea) {
        let change = self.chunks.set_view(view);
        for pos in change.forget {
            let mut packet = Vec::new();
            let _ = VarInt(plank_protocol::ids::play::clientbound::FORGET_LEVEL_CHUNK)
                .encode(&mut packet);
            let _ = pos.pack().encode(&mut packet);
            self.send_bytes(&Bytes::from(packet));
        }
    }

    // -----------------------------------------------------------------------------------------
    // Tick
    // -----------------------------------------------------------------------------------------

    /// Movement bookkeeping (with the flying kick) and keep-alive, like vanilla's
    /// `ServerGamePacketListenerImpl.tick`; chunks are sent separately by
    /// [`Player::send_chunks`] once the chunk lifecycle has run. Unconfirmed teleports are
    /// re-sent by the next move packet, not here (`updateAwaitingTeleport`).
    pub fn tick(&mut self, now: Instant, millis: u64, runs_normally: bool) {
        if self.disconnected {
            return;
        }
        // The boarding cooldown counts down like an entity's (`Entity.tick`).
        if self.boarding_cooldown > 0 {
            self.boarding_cooldown -= 1;
        }
        // M11c2 SC: `ServerPlayer` ticks its warden spawn tracker every tick.
        self.warden_tracker.tick();
        // Vanilla ticks the chat spam counter in the packet listener's tick.
        self.chat_spam.tick();
        // While the game is paused (`/tick freeze`) `tick()` skips `tickPlayer`
        // entirely: the listener tick count and the rest of the movement
        // bookkeeping do not advance (keep-alive below still runs).
        self.movement.start_sweep_budget();
        if runs_normally && self.tick_movement() {
            return;
        }
        self.keep_alive(now, millis);
    }

    /// `ServerCommonPacketListenerImpl.keepConnectionAlive`, with Paper's longer grace for a
    /// pending reply: a new challenge every 15 seconds, and a pending one disconnects only
    /// after 30 seconds (Paper's `paper.playerconnection.keepalive` default).
    fn keep_alive(&mut self, now: Instant, millis: u64) {
        let elapsed = now.duration_since(self.keep_alive_sent);
        if elapsed < KEEP_ALIVE_INTERVAL {
            return;
        }
        if self.keep_alive_pending.is_some() {
            if elapsed >= KEEP_ALIVE_TIMEOUT {
                self.kick(TextComponent::translatable("disconnect.timeout", vec![]));
            }
            return;
        }
        let challenge = i64::try_from(millis).unwrap_or(i64::MAX);
        self.keep_alive_pending = Some(challenge);
        self.keep_alive_sent = now;
        self.send(&play::KeepAlive { id: challenge });
    }

    /// Sends the next client-paced batch of chunks that are sendable: the chunk and its 8
    /// neighbours are loaded (R72, `ChunkManager::is_sendable`).
    pub fn send_chunks(&mut self, chunks: &ChunkManager) {
        if self.disconnected {
            return;
        }
        let batch = self.chunks.next_batch(|pos| chunks.is_sendable(pos));
        if batch.is_empty() {
            return;
        }
        self.send(&ChunkBatchStart);
        for pos in &batch {
            // Sendable implies loaded; the fallback only guards against a lifecycle bug.
            let Some(chunk) = chunks.get(*pos) else {
                warn!("chunk {pos} was sendable but is not loaded");
                continue;
            };
            match encode_chunk(chunk) {
                Ok(packet) => {
                    self.send(&packet);
                    // Paper's extra packets of a chunk with more than 750 block entities.
                    for extra in excess_block_entities(chunk) {
                        self.send(&extra);
                    }
                }
                Err(e) => warn!("failed to encode chunk {pos}: {e}"),
            }
        }
        self.send(&ChunkBatchFinished {
            batch_size: VarInt(i32::try_from(batch.len()).unwrap_or(i32::MAX)),
        });
    }
}

fn chunk_of(pos: Vec3) -> ChunkPos {
    // Coordinates are finite and within the world border, so the casts cannot overflow.
    #[allow(clippy::cast_possible_truncation)]
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
    .chunk()
}

fn id(text: &str) -> Identifier {
    Identifier::parse(text).unwrap_or_else(|e| panic!("static identifier {text}: {e}"))
}

/// The shoulder entities of a stored player document (M11d PR).
/// The sleep a stored document restores: `sleeping_pos`, or the three `SleepingX/Y/Z` keys
/// of an older save (the official data fix turns them into it), with a zero timer.
fn sleep_info(raw: Option<&Compound>) -> Option<plank_game::entity::players::SleepInfo> {
    let raw = raw?;
    let pos = match raw.int_array("sleeping_pos") {
        Some([x, y, z]) => BlockPos::new(*x, *y, *z),
        _ => BlockPos::new(
            raw.int("SleepingX")?,
            raw.int("SleepingY")?,
            raw.int("SleepingZ")?,
        ),
    };
    Some(plank_game::entity::players::SleepInfo { pos, timer: 0 })
}

/// The `Tags` of a stored player document (`Entity`'s tag list codec, limited to
/// [`plank_game::entity::MAX_ENTITY_TAG_COUNT`] entries; a longer or non-string list
/// reads as no tags, like a codec failure).
fn player_tags(raw: Option<&Compound>) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let Some(tags) = raw.list("Tags") else {
        return Vec::new();
    };
    if tags.len() > plank_game::entity::MAX_ENTITY_TAG_COUNT {
        return Vec::new();
    }
    let mut result = Vec::with_capacity(tags.len());
    for tag in tags {
        match tag {
            plank_nbt::Tag::String(tag) => result.push(tag.clone()),
            _ => return Vec::new(),
        }
    }
    result
}

fn shoulder_data(raw: Option<&Compound>) -> plank_game::entity::mob::shoulder::ShoulderData {
    let mut shoulders = plank_game::entity::mob::shoulder::ShoulderData::default();
    if let Some(raw) = raw {
        shoulders.load(raw);
    }
    shoulders
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_of_negative_coordinates() {
        assert_eq!(chunk_of(Vec3::new(-0.5, 64.0, 15.9)), ChunkPos::new(-1, 0));
    }
}
