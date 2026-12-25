//! Real-time survival scripts for the M10 living suites (M10 design §3 W0b, X2; §4; spikes
//! S9–S15 in `reference/m10-research/spikes-m10-x2.md`).
//!
//! Players are never frozen by `/tick freeze` (DM §1.1), so living scenarios run at the real
//! 20 ticks per second and are compared as **sequences of observed values per event** (health
//! after each hit, food and saturation at each `set_health`, the packet kinds of a death)
//! rather than tick by tick.
//!
//! * [`LivingPlayer`] is a scripted survival client that behaves like the vanilla one where the
//!   living rules can see it: it answers keep-alives, teleports and chunk batches, sends
//!   `client_tick_end` every client tick and a position reminder every 20 ticks while alive
//!   (magma, berry bushes and the fall code read the moves), sends `player_loaded` after the join
//!   **and after every respawn** (or holds it back, [`LoadedPolicy::Hold`], to probe the load
//!   window), stays on the death screen until told to respawn ([`RespawnPolicy::Manual`]) or
//!   respawns as soon as `player_combat_kill` arrives ([`RespawnPolicy::Immediate`], the
//!   `immediate_respawn` behaviour), and records every packet with its arrival time.
//!   Actions: chat commands, moves with an explicit ground flag, scripted falls
//!   ([`LivingCrew::fall`]: a teleport up, descending moves with `on_ground` false, a landing
//!   move with `on_ground` true), sneaking (`player_input`), hotbar selection, `use_item`, the
//!   release of the used item (`player_action` 6), `use_item_on` and `client_command` respawn.
//! * [`LivingCrew`] holds the players of one server and pumps them together (so their arrival
//!   times share one clock), runs RCON commands while still pumping, and renders
//!   [`LivingCrew::timeline`]: one line per packet since a [`Marks`], prefixed with the
//!   milliseconds since the crew joined, decoding the living packets (`set_health`,
//!   `set_experience`, `damage_event` with the damage type's name, `hurt_animation`,
//!   `entity_event`, `player_combat_kill` with its message, `respawn`, the effect packets,
//!   attributes with names, synched data, sounds without seeds, entities, slots and equipment,
//!   chat). Chunks, light, time, keep-alives and entity moves are left out.
//! * [`LivingCrew::save_bodies`] writes the raw bodies of the living packets a script received,
//!   for golden fixtures (`<packet>.<case>.bin`, see `tests/fixtures/26.3/README.md`).
//!
//! The servers are [`TickServer`]s (Paper throwaway or in-process Plank with the same flat world
//! and rules); a living script never freezes them.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::pin::Pin;
use std::task::Poll;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use plank_items::ItemStack;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::configuration::RegistryData;
use plank_protocol::packets::play::{
    self, AcceptTeleportation, AddEntity, AddEntityMotion, Animate, BlockUpdate, ChangeDifficulty,
    ChatCommand, ChunkBatchReceived, ClickType, ClientCommand, ClientCommandAction, ContainerClick,
    ContainerClose, Cooldown, DamageEvent, EntityDataValue, EntityEvent, GameEvent, HurtAnimation,
    InteractionHand, LevelEvent, PlayerAbilities, PlayerAction, PlayerActionKind, PlayerCombatEnd,
    PlayerCombatKill, PlayerInput, PlayerLoaded, PlayerPosition, RemoveEntities, RemoveMobEffect,
    Respawn, SetCarriedItem, SetDefaultSpawnPosition, SetEntityData, SetEntityMotion,
    SetExperience, SetHealth, SetHeldSlot, SetTime, Sound, SoundEntity, SoundEventRef,
    TakeItemEntity, UpdateAttributes, UpdateMobEffect, UseItem, UseItemOn,
};
use plank_protocol::types::{BlockHitResult, BoundedString, VarInt};
use plank_protocol::{Decode, Encode, Packet, State, decode_exact};
use plank_types::BlockPos;

use crate::client::{
    ADD_ENTITY_MOTION, Captured, JoinTrace, KnownPacks, SystemMessage, TestClient, teleported,
};
use crate::comparison_rules::{spawn_rotation, without_random_pitch};
use crate::inventory_cases::encoded_text;
use crate::rcon::Rcon;
use crate::stacks::{self, MenuView};
pub use crate::tick_cases::Kind;
use crate::tick_cases::{OPERATOR_LEVEL, TickServer};
use crate::tick_cases::{add_tick_objective, parse_score, player_ticks_command};

/// One client tick.
pub const CLIENT_TICK: Duration = Duration::from_millis(50);

/// Client ticks between two position reminders of a still client (vanilla's
/// `positionReminder`).
pub const POSITION_REMINDER_TICKS: u32 = 20;

/// How long a real client needs to apply a teleport before confirming it.
const TELEPORT_CONFIRM_DELAY: Duration = Duration::from_millis(100);

/// How long the join may take (login to permission level and `player_loaded`).
const JOIN_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a teleport may take to arrive and be confirmed.
const TELEPORT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a scripted fall's landing is watched before the call returns.
pub const LANDING_WATCH: Duration = Duration::from_millis(1500);

/// The packets a living timeline never shows: chunks, light, time, keep-alives, latency and
/// entity moves.
pub fn is_noise(id: i32) -> bool {
    matches!(
        id,
        cb::KEEP_ALIVE
            | cb::SET_TIME
            | cb::LEVEL_CHUNK_WITH_LIGHT
            | cb::LIGHT_UPDATE
            | cb::CHUNK_BATCH_START
            | cb::CHUNK_BATCH_FINISHED
            | cb::CHUNKS_BIOMES
            | cb::FORGET_LEVEL_CHUNK
            | cb::SET_CHUNK_CACHE_CENTER
            | cb::BUNDLE_DELIMITER
            | cb::MOVE_ENTITY_POS
            | cb::MOVE_ENTITY_POS_ROT
            | cb::MOVE_ENTITY_ROT
            | cb::ROTATE_HEAD
            | cb::ENTITY_POSITION_SYNC
            | cb::PLAYER_INFO_UPDATE
            | cb::PING
            | cb::BLOCK_CHANGED_ACK
            | cb::WAYPOINT
    )
}

/// The packets whose bodies [`LivingCrew::save_bodies`] keeps (the M10 living packets and the
/// ones a living event changes).
pub fn is_living_packet(id: i32) -> bool {
    matches!(
        id,
        cb::SET_HEALTH
            | cb::SET_EXPERIENCE
            | cb::DAMAGE_EVENT
            | cb::HURT_ANIMATION
            | cb::ENTITY_EVENT
            | cb::PLAYER_COMBAT_KILL
            | cb::PLAYER_COMBAT_ENTER
            | cb::PLAYER_COMBAT_END
            | cb::RESPAWN
            | cb::UPDATE_MOB_EFFECT
            | cb::REMOVE_MOB_EFFECT
            | cb::COOLDOWN
            | cb::UPDATE_ATTRIBUTES
            | cb::SET_ENTITY_DATA
            | cb::SOUND
            | cb::SOUND_ENTITY
            | cb::SYSTEM_CHAT
            | cb::SET_DEFAULT_SPAWN_POSITION
            | cb::GAME_EVENT
            | cb::SET_ENTITY_MOTION
            | ADD_ENTITY_MOTION
            | cb::REMOVE_ENTITIES
            | cb::ADD_ENTITY
            | cb::SET_EQUIPMENT
            | cb::TAKE_ITEM_ENTITY
    )
}

// =============================================================================================
// Players
// =============================================================================================

/// What a [`LivingPlayer`] does on the death screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RespawnPolicy {
    /// Stay dead until [`LivingPlayer::respawn`] is called.
    Manual,
    /// Send `client_command` `PERFORM_RESPAWN` as soon as `player_combat_kill` arrives, as the
    /// vanilla client does with `immediate_respawn`.
    Immediate,
}

/// When a [`LivingPlayer`] sends `player_loaded`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadedPolicy {
    /// Like the vanilla client: once the level started loading and the position is confirmed,
    /// after the join and after every respawn.
    Auto,
    /// Never on its own (see [`LivingPlayer::send_loaded`]); probes the load window.
    Hold,
}

/// A scripted survival client (see the module documentation).
#[allow(
    clippy::struct_excessive_bools,
    reason = "the independent states of a client"
)]
pub struct LivingPlayer {
    name: String,
    client: TestClient,
    trace: JoinTrace,
    arrivals: Vec<Instant>,
    sequence: i32,
    position: Option<[f64; 3]>,
    on_ground: bool,
    /// The next teleport goes into the air: its acceptance clears `on_ground`.
    teleport_into_air: bool,
    yaw: f32,
    pitch: f32,
    confirmed_teleport: bool,
    load_start_seen: bool,
    loaded_sent: bool,
    dead: bool,
    reminder: u32,
    /// What the player does on the death screen.
    pub respawn: RespawnPolicy,
    /// When the player sends `player_loaded`.
    pub loaded: LoadedPolicy,
    /// Whether the client ticks (`client_tick_end` and position reminders) while pumped.
    pub ticking: bool,
}

impl LivingPlayer {
    /// Logs in offline as `name` and reads until the play `login` packet arrived.
    pub async fn connect(server: &TickServer, name: &str) -> Result<Self> {
        let mut trace = JoinTrace::default();
        let client =
            TestClient::login_and_configure(server.addr(), name, &mut trace, KnownPacks::Echo)
                .await?;
        let arrivals = vec![Instant::now(); trace.packets.len()];
        let mut player = Self {
            name: name.to_owned(),
            client,
            trace,
            arrivals,
            sequence: 0,
            position: None,
            on_ground: true,
            teleport_into_air: false,
            yaw: 0.0,
            pitch: 0.0,
            confirmed_teleport: false,
            load_start_seen: false,
            loaded_sent: false,
            dead: false,
            reminder: 0,
            respawn: RespawnPolicy::Manual,
            loaded: LoadedPolicy::Auto,
            ticking: true,
        };
        let login = cb::LOGIN;
        let ok = player
            .pump_until(JOIN_TIMEOUT, &mut |t| t.first(State::Play, login).is_some())
            .await?;
        if !ok {
            bail!("{name}: no play login within {JOIN_TIMEOUT:?}");
        }
        Ok(player)
    }

    /// The player's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The player's own entity id (from the play `login`).
    pub fn entity_id(&self) -> i32 {
        self.trace.own_entity_id().unwrap_or(-1)
    }

    /// Everything received so far.
    pub fn trace(&self) -> &JoinTrace {
        &self.trace
    }

    /// When packet `index` of the trace arrived.
    pub fn arrival(&self, index: usize) -> Option<Instant> {
        self.arrivals.get(index).copied()
    }

    /// The current length of the trace.
    pub fn mark(&self) -> usize {
        self.trace.packets.len()
    }

    /// Where the client stands: the last teleport received or the last move sent.
    pub fn position(&self) -> Option<[f64; 3]> {
        self.position
    }

    /// Whether the client is on the death screen.
    pub fn is_dead(&self) -> bool {
        self.dead
    }

    /// Whether the client sent `player_loaded` since the last join or respawn.
    pub fn is_loaded(&self) -> bool {
        self.loaded_sent
    }

    /// Whether the last teleport was confirmed (moves are accepted).
    pub fn teleport_confirmed(&self) -> bool {
        self.confirmed_teleport
    }

    /// The last health a `set_health` carried.
    pub fn health(&self) -> Option<f32> {
        self.trace
            .packets
            .iter()
            .rev()
            .find(|p| p.state == State::Play && p.id == cb::SET_HEALTH)
            .and_then(|p| decode_exact::<SetHealth>(&p.body).ok())
            .map(|h| h.health)
    }

    /// The last `set_health` (health, food, saturation).
    pub fn last_set_health(&self) -> Option<SetHealth> {
        self.trace
            .packets
            .iter()
            .rev()
            .find(|p| p.state == State::Play && p.id == cb::SET_HEALTH)
            .and_then(|p| decode_exact::<SetHealth>(&p.body).ok())
    }

    /// Reads and answers packets until `done(trace)` holds or `timeout` elapses (without
    /// ticking the client; see [`LivingCrew::pump`]). Returns whether `done` was reached.
    pub async fn pump_until(
        &mut self,
        timeout: Duration,
        done: &mut dyn FnMut(&JoinTrace) -> bool,
    ) -> Result<bool> {
        let deadline = tokio::time::Instant::now() + timeout;
        if done(&self.trace) {
            return Ok(true);
        }
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Ok(done(&self.trace));
            }
            let (id, body) = match tokio::time::timeout(deadline - now, self.client.read()).await {
                Err(_) => return Ok(done(&self.trace)),
                Ok(Err(e)) if is_read_timeout(&e) => continue,
                Ok(Err(e)) => return Err(e.context(format!("{} reading", self.name))),
                Ok(Ok(packet)) => packet,
            };
            self.answer(id, body).await?;
            if done(&self.trace) {
                return Ok(true);
            }
        }
    }

    /// Reads and answers packets for `duration` (without ticking the client).
    pub async fn read_for(&mut self, duration: Duration) -> Result<()> {
        self.pump_until(duration, &mut |_| false).await?;
        Ok(())
    }

    /// One client tick: `client_tick_end`, and every [`POSITION_REMINDER_TICKS`] a position
    /// reminder (`move_player_pos` at the current position) while alive and loaded.
    async fn client_tick(&mut self) -> Result<()> {
        if !self.ticking {
            return Ok(());
        }
        self.reminder += 1;
        if self.reminder >= POSITION_REMINDER_TICKS
            && !self.dead
            && self.loaded_sent
            && self.confirmed_teleport
            && let Some([x, y, z]) = self.position
        {
            self.reminder = 0;
            self.send(&play::MovePlayerPos {
                x,
                y,
                z,
                flags: if self.on_ground {
                    play::move_flags::ON_GROUND
                } else {
                    0
                },
            })
            .await?;
        }
        self.send(&play::ClientTickEnd).await
    }

    /// Sends any serverbound play packet.
    pub async fn send<P: Packet + Encode>(&mut self, packet: &P) -> Result<()> {
        self.client.send(packet).await
    }

    /// Sends `chat_command` (unsigned); a leading `/` is removed.
    pub async fn command(&mut self, command: &str) -> Result<()> {
        let command = command.strip_prefix('/').unwrap_or(command);
        self.send(&ChatCommand {
            command: BoundedString(command.to_owned()),
        })
        .await
    }

    /// Sends one move to `(x, y, z)` with the ground flag `on_ground` (no `client_tick_end`:
    /// the crew's tick sends it). The position becomes the reminder position.
    pub async fn move_to(&mut self, x: f64, y: f64, z: f64, on_ground: bool) -> Result<()> {
        self.send(&play::MovePlayerPos {
            x,
            y,
            z,
            flags: if on_ground {
                play::move_flags::ON_GROUND
            } else {
                0
            },
        })
        .await?;
        self.position = Some([x, y, z]);
        self.on_ground = on_ground;
        self.reminder = 0;
        Ok(())
    }

    /// Sends `player_input` with these [`play::input_flags`] (`SHIFT` sneaks).
    pub async fn input(&mut self, flags: u8) -> Result<()> {
        self.send(&PlayerInput { flags }).await
    }

    /// Sets the rotation the next `use_item` carries (the server snaps the player to it).
    pub fn set_look(&mut self, yaw: f32, pitch: f32) {
        self.yaw = yaw;
        self.pitch = pitch;
    }

    /// Selects hotbar slot `slot` (`set_carried_item`).
    pub async fn select(&mut self, slot: i16) -> Result<()> {
        self.send(&SetCarriedItem { slot }).await
    }

    /// Uses the item in `hand` (`use_item` at the client's rotation). Returns the sequence.
    pub async fn use_item(&mut self, hand: InteractionHand) -> Result<i32> {
        self.sequence += 1;
        let sequence = self.sequence;
        self.send(&UseItem {
            hand,
            sequence: VarInt(sequence),
            yaw: self.yaw,
            pitch: self.pitch,
        })
        .await?;
        Ok(sequence)
    }

    /// Releases the used item (`player_action` `RELEASE_USE_ITEM`, status 6 on the wire).
    pub async fn release_use(&mut self) -> Result<()> {
        self.send(&PlayerAction {
            action: PlayerActionKind::ReleaseUseItem,
            pos: BlockPos::new(0, 0, 0),
            face: 0,
            sequence: VarInt(0),
        })
        .await
    }

    /// Uses the item in `hand` on the top face of `pos` (its centre). Returns the sequence.
    pub async fn use_item_on(&mut self, hand: InteractionHand, pos: BlockPos) -> Result<i32> {
        self.sequence += 1;
        let sequence = self.sequence;
        self.send(&UseItemOn {
            hand,
            hit: BlockHitResult {
                pos,
                face: plank_protocol::types::direction::UP,
                cursor: [0.5, 1.0, 0.5],
                inside: false,
                world_border_hit: false,
            },
            sequence: VarInt(sequence),
        })
        .await?;
        Ok(sequence)
    }

    /// Sends `client_command` `PERFORM_RESPAWN` (the death screen's button).
    pub async fn respawn(&mut self) -> Result<()> {
        self.send(&ClientCommand {
            action: ClientCommandAction::PerformRespawn,
        })
        .await
    }

    /// Sends `player_loaded` now (for [`LoadedPolicy::Hold`] scripts).
    pub async fn send_loaded(&mut self) -> Result<()> {
        self.send(&PlayerLoaded).await?;
        self.loaded_sent = true;
        Ok(())
    }

    /// Records one play packet and answers it like a vanilla client.
    async fn answer(&mut self, id: i32, body: Vec<u8>) -> Result<()> {
        let own = self.trace.own_entity_id();
        match id {
            cb::KEEP_ALIVE => {
                let keep_alive: i64 = decode_exact(&body)?;
                self.send(&play::KeepAliveResponse { id: keep_alive })
                    .await?;
            }
            cb::PLAYER_POSITION => {
                let p: PlayerPosition = decode_exact(&body)?;
                self.position = Some(teleported(self.position, &p));
                // A position reminder from here on must not claim ground over air.
                if std::mem::take(&mut self.teleport_into_air) {
                    self.on_ground = false;
                }
                tokio::time::sleep(TELEPORT_CONFIRM_DELAY).await;
                self.send(&AcceptTeleportation {
                    teleport_id: p.teleport_id,
                    x: p.x,
                    y: p.y,
                    z: p.z,
                    yaw: p.yaw,
                    pitch: p.pitch,
                })
                .await?;
                self.confirmed_teleport = true;
            }
            cb::LEVEL_CHUNK_WITH_LIGHT => self.trace.chunks += 1,
            cb::CHUNK_BATCH_FINISHED => {
                self.send(&ChunkBatchReceived {
                    desired_chunks_per_tick: 64.0,
                })
                .await?;
            }
            cb::GAME_EVENT => {
                if body.first() == Some(&play::game_event::LEVEL_CHUNKS_LOAD_START) {
                    self.load_start_seen = true;
                }
            }
            cb::RESPAWN => {
                // A new local player: it loads the level again and confirms its new position.
                self.dead = false;
                self.confirmed_teleport = false;
                self.load_start_seen = false;
                self.loaded_sent = false;
                self.on_ground = true;
            }
            cb::SET_HEALTH => {
                if let Ok(h) = decode_exact::<SetHealth>(&body) {
                    self.dead = h.health <= 0.0;
                }
            }
            cb::PLAYER_COMBAT_KILL => {
                let mine = decode_exact::<PlayerCombatKill>(&body)
                    .is_ok_and(|k| Some(k.player_id.0) == own);
                if mine {
                    self.dead = true;
                    if self.respawn == RespawnPolicy::Immediate {
                        self.respawn().await?;
                    }
                }
            }
            cb::DISCONNECT => {
                let kicked = crate::client::Kicked::from_body(State::Play, &body);
                self.record(id, body);
                return Err(anyhow::Error::new(kicked).context(format!("{} kicked", self.name)));
            }
            _ => {}
        }
        self.record(id, body);
        if self.loaded == LoadedPolicy::Auto
            && self.load_start_seen
            && self.confirmed_teleport
            && !self.loaded_sent
        {
            self.send(&PlayerLoaded).await?;
            self.loaded_sent = true;
        }
        Ok(())
    }

    fn record(&mut self, id: i32, body: Vec<u8>) {
        self.trace.packets.push(Captured {
            state: State::Play,
            id,
            body,
            version: self.client.version(),
        });
        self.arrivals
            .resize(self.trace.packets.len(), Instant::now());
    }

    /// Quits (the connection is dropped) and returns the trace.
    pub fn into_trace(self) -> JoinTrace {
        self.trace
    }
}

// =============================================================================================
// Crews
// =============================================================================================

/// The trace length of every player of a crew at one point; the default marks the start of
/// every trace (a join's own packets included).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks(Vec<usize>);

/// The ticks [`LivingCrew::heal`] counts.
const HEAL_TICKS: i64 = 12;

/// How long [`LivingCrew::heal`] waits for the next of them.
const HEAL_STANDSTILL: Duration = Duration::from_secs(10);

/// The players of one server, pumped together (see the module documentation).
pub struct LivingCrew {
    players: Vec<LivingPlayer>,
    rcon: Option<Rcon>,
    epoch: Instant,
    damage_types: Vec<String>,
    /// The entity id of the tick clock ([`LivingCrew::start_clock`]).
    clock: Option<i32>,
}

impl LivingCrew {
    /// Joins `names` in order (each waits for permission level 4 when it is an operator of
    /// `server`, and for its `player_loaded`), then pumps everyone for a second.
    pub async fn join(server: &TickServer, names: &[&str]) -> Result<Self> {
        // Before anyone joins, for [`LivingCrew::heal`].
        let mut rcon = server.connect()?;
        add_tick_objective(&mut rcon)?;
        let mut players = Vec::new();
        for name in names {
            let mut player = LivingPlayer::connect(server, name).await?;
            let op = server.is_operator(name);
            let mut level = None;
            let ready = player
                .pump_until(JOIN_TIMEOUT, &mut |t| {
                    level = t.permission_level().ok().flatten();
                    !op || level == Some(OPERATOR_LEVEL)
                })
                .await?;
            if !ready {
                bail!("{name} joined with permission level {level:?}");
            }
            players.push(player);
        }
        let damage_types = players
            .first()
            .map_or_else(Vec::new, |p| damage_type_names(p.trace()));
        let mut crew = Self {
            players,
            rcon: Some(rcon),
            epoch: Instant::now(),
            damage_types,
            clock: None,
        };
        let deadline = Instant::now() + JOIN_TIMEOUT;
        while !crew
            .players
            .iter()
            .all(|p| p.loaded_sent && p.confirmed_teleport)
        {
            if Instant::now() >= deadline {
                bail!("not every player loaded within {JOIN_TIMEOUT:?}");
            }
            crew.pump(CLIENT_TICK * 2).await?;
        }
        crew.pump(Duration::from_secs(1)).await?;
        Ok(crew)
    }

    /// The player called `name`.
    pub fn player(&mut self, name: &str) -> Result<&mut LivingPlayer> {
        self.players
            .iter_mut()
            .find(|p| p.name == name)
            .with_context(|| format!("no player {name}"))
    }

    /// The player called `name`, read only.
    pub fn get(&self, name: &str) -> Result<&LivingPlayer> {
        self.players
            .iter()
            .find(|p| p.name == name)
            .with_context(|| format!("no player {name}"))
    }

    /// Every player.
    pub fn players(&self) -> &[LivingPlayer] {
        &self.players
    }

    /// The crew's clock origin (timeline times count from it).
    pub fn epoch(&self) -> Instant {
        self.epoch
    }

    /// Milliseconds since the epoch.
    pub fn now_ms(&self) -> u128 {
        self.epoch.elapsed().as_millis()
    }

    /// Pumps every player for `duration` in client ticks: each tick reads for
    /// [`CLIENT_TICK`] and then ticks every client.
    pub async fn pump(&mut self, duration: Duration) -> Result<()> {
        let end = Instant::now() + duration;
        loop {
            let now = Instant::now();
            if now >= end {
                return Ok(());
            }
            let slice = CLIENT_TICK.min(end - now);
            let results = join_all(self.players.iter_mut().map(|p| p.read_for(slice))).await;
            results.into_iter().collect::<Result<Vec<()>>>()?;
            for player in &mut self.players {
                player.client_tick().await?;
            }
        }
    }

    /// Pumps every player until `done(crew players)` holds (checked every client tick) or
    /// `timeout` elapses. Returns whether `done` was reached.
    pub async fn pump_until(
        &mut self,
        timeout: Duration,
        done: &mut dyn FnMut(&[LivingPlayer]) -> bool,
    ) -> Result<bool> {
        let end = Instant::now() + timeout;
        loop {
            if done(&self.players) {
                return Ok(true);
            }
            if Instant::now() >= end {
                return Ok(false);
            }
            self.pump(CLIENT_TICK).await?;
        }
    }

    /// Pumps for `n` client ticks.
    pub async fn ticks(&mut self, n: u32) -> Result<()> {
        self.pump(CLIENT_TICK * n).await
    }

    /// Runs `command` through RCON while the players keep being pumped; returns the answer.
    pub async fn rcon(&mut self, command: &str) -> Result<String> {
        let mut rcon = self.rcon.take().context("the RCON connection was lost")?;
        let owned = command.to_owned();
        let handle = tokio::task::spawn_blocking(move || {
            let answer = rcon.command(&owned);
            (rcon, answer)
        });
        while !handle.is_finished() {
            self.pump(CLIENT_TICK).await?;
        }
        let (rcon, answer) = handle.await.context("the RCON task panicked")?;
        self.rcon = Some(rcon);
        answer.with_context(|| format!("RCON `{command}`"))
    }

    /// Runs several RCON commands in order.
    pub async fn rcons(&mut self, commands: &[&str]) -> Result<Vec<String>> {
        let mut answers = Vec::new();
        for command in commands {
            answers.push(self.rcon(command).await?);
        }
        Ok(answers)
    }

    /// Runs `commands` through RCON one right after the other (the next is sent as soon as the
    /// last was answered, without a client tick in between) while the players keep being
    /// pumped. Both servers run commands between two ticks, so a short list usually lands
    /// between the same two; [`LivingCrew::server_ticks`] tells whether it did.
    pub async fn rcon_burst(&mut self, commands: &[&str]) -> Result<Vec<String>> {
        let mut rcon = self.rcon.take().context("the RCON connection was lost")?;
        let owned: Vec<String> = commands.iter().map(|c| (*c).to_owned()).collect();
        let handle = tokio::task::spawn_blocking(move || {
            let answers: Result<Vec<String>> = owned.iter().map(|c| rcon.command(c)).collect();
            (rcon, answers)
        });
        while !handle.is_finished() {
            self.pump(CLIENT_TICK).await?;
        }
        let (rcon, answers) = handle.await.context("the RCON task panicked")?;
        self.rcon = Some(rcon);
        answers.with_context(|| format!("RCON {commands:?}"))
    }

    /// Sends `command` as a chat command of `name` (an operator) and pumps `after`.
    pub async fn command(&mut self, name: &str, command: &str, after: Duration) -> Result<()> {
        self.player(name)?.command(command).await?;
        self.pump(after).await
    }

    /// The current marks.
    pub fn marks(&self) -> Marks {
        Marks(self.players.iter().map(LivingPlayer::mark).collect())
    }

    /// Teleports `name` with RCON `tp` to `(x, y, z)` and waits until the client confirmed
    /// it (and stands there).
    /// A dead player is respawned first (a dead player never receives the teleport).
    pub async fn teleport(&mut self, name: &str, x: f64, y: f64, z: f64) -> Result<()> {
        self.teleport_to(name, x, y, z, false).await
    }

    /// [`Self::teleport`], where with `into_air` the player does not stand at the target.
    async fn teleport_to(
        &mut self,
        name: &str,
        x: f64,
        y: f64,
        z: f64,
        into_air: bool,
    ) -> Result<()> {
        let index = self.index(name)?;
        if self.players[index].is_dead() {
            self.players[index].respawn().await?;
            let back = self
                .pump_until(TELEPORT_TIMEOUT, &mut |players| {
                    let p = &players[index];
                    !p.is_dead() && p.confirmed_teleport
                })
                .await?;
            if !back {
                bail!("{name} was dead and did not respawn within {TELEPORT_TIMEOUT:?}");
            }
            self.ticks(4).await?;
        }
        let mark = self.get(name)?.mark();
        self.players[index].teleport_into_air = into_air;
        self.rcon(&format!("tp {name} {x} {y} {z}")).await?;
        let arrived = self
            .pump_until(TELEPORT_TIMEOUT, &mut |players| {
                let p = &players[index];
                p.trace
                    .play_since(mark, cb::PLAYER_POSITION)
                    .next()
                    .is_some()
                    && p.confirmed_teleport
            })
            .await?;
        if !arrived {
            let dead = self.players[index].is_dead();
            bail!(
                "{name}: no teleport to ({x}, {y}, {z}) within {TELEPORT_TIMEOUT:?} (dead: {dead})"
            );
        }
        // The confirmation is sent 100 ms after the teleport; one more tick lets it land.
        self.ticks(2).await?;
        let player = self.player(name)?;
        player.position = Some([x, y, z]);
        player.on_ground = !into_air;
        Ok(())
    }

    /// A scripted fall of `name`: a teleport to `(x, top, z)`, then moves down by `step` per
    /// client tick with `on_ground` false until `land_y`, then the landing. With `land_delta`
    /// false the client first reaches `land_y` in the air and lands with a move of zero length
    /// (the fall distance is exactly `top - land_y`); with `land_delta` true the last step itself
    /// carries `on_ground` true. Pumps [`LANDING_WATCH`] after the landing.
    #[allow(clippy::too_many_arguments)]
    pub async fn fall(
        &mut self,
        name: &str,
        x: f64,
        z: f64,
        top: f64,
        land_y: f64,
        step: f64,
        land_delta: bool,
    ) -> Result<()> {
        self.teleport_to(name, x, top, z, true).await?;
        let mut y = top;
        loop {
            let next = (y - step).max(land_y);
            #[allow(
                clippy::float_cmp,
                reason = "the landing height is copied, not computed"
            )]
            let last = next == land_y;
            self.player(name)?
                .move_to(x, next, z, last && land_delta)
                .await?;
            self.pump(CLIENT_TICK).await?;
            y = next;
            if last {
                break;
            }
        }
        if !land_delta {
            self.player(name)?.move_to(x, land_y, z, true).await?;
        }
        self.pump(LANDING_WATCH).await
    }

    /// A scripted walk of `name`: a teleport to `from`, then one move per client tick in
    /// strides of at most `stride` blocks to `to` (on the ground, one height), with a rest
    /// of [`LANDING_WATCH`] after the last. The player's position corrections (a refused move)
    /// are what a case then records.
    pub async fn walk(
        &mut self,
        name: &str,
        from: (f64, f64, f64),
        to: (f64, f64, f64),
        stride: f64,
    ) -> Result<()> {
        self.teleport(name, from.0, from.1, from.2).await?;
        self.pump(LANDING_WATCH).await?;
        let (dx, dy, dz) = (to.0 - from.0, to.1 - from.1, to.2 - from.2);
        let length = (dx * dx + dy * dy + dz * dz).sqrt();
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a small positive step count"
        )]
        let steps = (length / stride).ceil().max(1.0) as u32;
        for step in 1..=steps {
            let t = f64::from(step) / f64::from(steps);
            self.player(name)?
                .move_to(from.0 + dx * t, from.1 + dy * t, from.2 + dz * t, true)
                .await?;
            self.pump(CLIENT_TICK).await?;
        }
        self.pump(LANDING_WATCH).await
    }

    /// The position of `name` in [`LivingCrew::players`] (for [`LivingCrew::pump_until`]).
    pub fn index(&self, name: &str) -> Result<usize> {
        self.players
            .iter()
            .position(|p| p.name == name)
            .with_context(|| format!("no player {name}"))
    }

    /// Starts the tick clock at `(x, y, z)`: an endless area effect cloud without effects whose
    /// radius grows by `CLOCK_STEP` every tick. Both servers send the radius of every tick
    /// to every client that tracks the cloud, in the same stream as everything else, so the
    /// last radius before a packet tells the server tick it was sent in, however late it
    /// arrives. The packets of this one entity, by its id, are left out of every timeline.
    ///
    /// It grows one block wider to each side every 1024 ticks, so it belongs well above every
    /// player; and Paper ticks it only near a player, which [`LivingCrew::check_clock`]
    /// verifies.
    pub async fn start_clock(&mut self, x: f64, y: f64, z: f64) -> Result<()> {
        let marks = self.marks();
        self.rcon(&format!(
            "summon minecraft:area_effect_cloud {x} {y} {z} {{Duration:-1,WaitTime:0,\
             Radius:{CLOCK_START}f,RadiusPerTick:{CLOCK_STEP}f}}"
        ))
        .await?;
        self.pump(Duration::from_millis(500)).await?;
        let kind = plank_items::registry::id_of("minecraft:entity_type", CLOCK_TYPE)
            .with_context(|| format!("no entity type {CLOCK_TYPE}"))?;
        let kind = i32::try_from(kind)?;
        for (player, from) in self.players.iter().zip(&marks.0) {
            // By type and place here, only to learn its id: everything else goes by the id.
            let spawned: Vec<i32> = player
                .trace
                .packets
                .iter()
                .skip(*from)
                .filter(|p| p.state == State::Play && p.id == cb::ADD_ENTITY)
                .filter_map(|p| decode_exact::<AddEntity>(&p.body).ok())
                .filter(|a| {
                    let off = [a.x - x, a.y - y, a.z - z];
                    a.entity_type.0 == kind && off.iter().all(|d| d.abs() < 1.0e-6)
                })
                .map(|a| a.entity_id.0)
                .collect();
            let [id] = spawned[..] else {
                bail!("{} sees the tick clocks {spawned:?}, not one", player.name);
            };
            if self.clock.is_some_and(|clock| clock != id) {
                bail!("{} sees another tick clock than the others", player.name);
            }
            self.clock = Some(id);
        }
        self.sync_clock().await
    }

    /// The server tick of every packet of `name` (the same index as its trace), counted from
    /// the start of the clock; `None` before the clock was seen and while the client does not
    /// track it (from its own respawn, or the removal of its body, until the clock is sent
    /// again).
    pub fn server_ticks(&self, name: &str) -> Result<Vec<Option<i64>>> {
        let clock = self.clock.context("the tick clock was not started")?;
        Ok(clock_ticks(&self.get(name)?.trace.packets, clock))
    }

    /// Pumps until a player saw the tick clock advance by `n` ticks: unlike a pause in
    /// milliseconds, it does not run short when the host or the server stops for a moment.
    pub async fn wait_server_ticks(&mut self, n: i64) -> Result<()> {
        let clock = self.clock.context("the tick clock was not started")?;
        let now = |players: &[LivingPlayer]| {
            let last = |p: &LivingPlayer| last_clock_tick(&p.trace.packets, clock);
            players.iter().filter_map(last).max()
        };
        let start = now(&self.players).context("no player sees the tick clock")?;
        let timeout = Duration::from_secs(30) + CLIENT_TICK * u32::try_from(n)? * 2;
        let done = self
            .pump_until(timeout, &mut |players| {
                now(players).is_some_and(|tick| tick >= start + n)
            })
            .await?;
        if !done {
            bail!(
                "RUN ERROR, not a difference between the servers: the tick clock did not \
                 advance {n} ticks within {timeout:?}"
            );
        }
        Ok(())
    }

    /// Has the server send its game time (`set_time`) to every client: adding nothing to the
    /// day time changes nothing, but both servers broadcast the result.
    async fn sync_clock(&mut self) -> Result<()> {
        self.rcon("time add 0").await?;
        self.pump(Duration::from_millis(200)).await
    }

    /// Checks the clock against every game time (`set_time`) the clients received since it
    /// started, the first right after its start and the last now: their difference never
    /// changes, or the cloud missed ticks.
    pub async fn check_clock(&mut self) -> Result<()> {
        self.sync_clock().await?;
        let mut most = 0;
        for player in &self.players {
            let ticks = self.server_ticks(&player.name)?;
            let mut offsets: Vec<i64> = Vec::new();
            for (packet, tick) in player.trace.packets.iter().zip(ticks) {
                // Before the first step the clock may be one tick short: a game time sent in
                // the tick of the summon goes out before that tick runs.
                if let Some(tick) = tick
                    && tick > 0
                    && packet.state == State::Play
                    && packet.id == cb::SET_TIME
                {
                    offsets.push(decode_exact::<SetTime>(&packet.body)?.game_time - tick);
                }
            }
            most = most.max(offsets.len());
            if offsets.windows(2).any(|w| w[0] != w[1]) {
                bail!(
                    "RUN ERROR, not a difference between the servers: the tick clock seen by {} \
                     missed ticks (game time minus clock: {offsets:?})",
                    player.name
                );
            }
        }
        if most < 2 {
            bail!(
                "RUN ERROR, not a difference between the servers: no client has two game times \
                 to check the tick clock against"
            );
        }
        Ok(())
    }

    /// Entity id → player name, for timelines.
    fn names(&self) -> BTreeMap<i32, String> {
        self.players
            .iter()
            .map(|p| (p.entity_id(), p.name.clone()))
            .collect()
    }

    /// The packets `name` received since `marks`, one line each (see the module
    /// documentation), prefixed with the arrival in milliseconds since the epoch.
    pub fn timeline(&self, marks: &Marks, name: &str) -> Result<Vec<String>> {
        let index = self.index(name)?;
        let player = &self.players[index];
        let from = marks.0.get(index).copied().unwrap_or(0);
        let names = self.names();
        let mut out = Vec::new();
        for (i, packet) in player.trace.packets.iter().enumerate().skip(from) {
            if packet.state != State::Play || is_noise(packet.id) {
                continue;
            }
            let ms = player
                .arrival(i)
                .map_or(0, |t| t.saturating_duration_since(self.epoch).as_millis());
            let line = render_line(packet, player.entity_id(), &names, &self.damage_types);
            out.push(format!("{ms:>7} {line}"));
        }
        Ok(out)
    }

    /// Writes the raw bodies of the living packets (see [`is_living_packet`]) `name` received
    /// since `marks` to `dir` as `<name>.<index>.<packet>.bin`, at most `per_kind` of each
    /// packet. Returns how many were written.
    pub fn save_bodies(
        &self,
        marks: &Marks,
        name: &str,
        dir: &Path,
        per_kind: usize,
    ) -> Result<usize> {
        let index = self.index(name)?;
        let player = &self.players[index];
        let from = marks.0.get(index).copied().unwrap_or(0);
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let mut counts: BTreeMap<i32, usize> = BTreeMap::new();
        let mut written = 0;
        for (i, packet) in player.trace.packets.iter().enumerate().skip(from) {
            if packet.state != State::Play || !is_living_packet(packet.id) {
                continue;
            }
            let count = counts.entry(packet.id).or_default();
            if *count >= per_kind {
                continue;
            }
            *count += 1;
            let packet_name = packet.name().trim_start_matches("minecraft:");
            let file = dir.join(format!("{name}.{i:05}.{packet_name}.bin"));
            std::fs::write(&file, &packet.body)
                .with_context(|| format!("writing {}", file.display()))?;
            written += 1;
        }
        Ok(written)
    }

    /// Quits everyone (connections dropped) and returns the traces by name.
    pub fn finish(self) -> BTreeMap<String, JoinTrace> {
        self.players
            .into_iter()
            .map(|p| (p.name.clone(), p.into_trace()))
            .collect()
    }
}

// =============================================================================================
// Differential living suites (M10 W5, SL)
// =============================================================================================

/// How often a scene build retries a command whose area is not loaded yet (every 250 ms).
const BUILD_RETRIES: u32 = 40;

/// The synched data indices of a player that its client chooses in its settings: the main arm
/// and the skin parts.
const CLIENT_CHOSEN: &[u8] = &[15, 16];

/// Whether a normalised timeline keeps the synched value `index` of an entity: everything but
/// what a player's client chooses ([`CLIENT_CHOSEN`]).
fn kept_data(index: u8, player: bool) -> bool {
    !(player && CLIENT_CHOSEN.contains(&index))
}

/// Whether the entity `id` is a player: the receiver, or named in `names` with something else
/// than a spawn label (`E<n>`) or the tick clock's name.
fn is_player(id: i32, own: i32, names: &BTreeMap<i32, String>) -> bool {
    let spawn_label = |name: &str| {
        name.strip_prefix('E')
            .is_some_and(|n| n.parse::<u32>().is_ok())
    };
    id == own
        || names
            .get(&id)
            .is_some_and(|name| name != "clock" && !spawn_label(name))
}

/// Sounds whose volume is drawn at random (the per-tick consume sounds: 0.5 or 1.0).
const RANDOM_VOLUME_SOUNDS: &[&str] = &[
    "entity.generic.eat src 7",
    "entity.generic.drink src 7",
    "item.honey_bottle.drink src 7",
];

impl LivingPlayer {
    /// Shift-clicks inventory-menu slot `slot` (window 0, `QUICK_MOVE`) without predicting
    /// anything: armor in the hotbar goes to its armor slot, a shield to the off hand. (Plank
    /// has no `/item`; this equips the same way on both servers.)
    pub async fn quick_move(&mut self, slot: i16) -> Result<()> {
        let state_id = MenuView::from_trace(&self.trace).map_or(0, |v| v.state_id(0));
        self.send(&ContainerClick {
            container_id: VarInt(0),
            state_id: VarInt(state_id),
            slot,
            button: 0,
            input: ClickType::QuickMove,
            changed_slots: Vec::new(),
            carried: stacks::hashed(&ItemStack::EMPTY)?,
        })
        .await
    }

    /// Swaps the main hand and the off hand (`player_action` `SWAP_ITEM_WITH_OFFHAND`).
    pub async fn swap_hands(&mut self) -> Result<()> {
        self.send(&PlayerAction {
            action: PlayerActionKind::SwapItemWithOffhand,
            pos: BlockPos::new(0, 0, 0),
            face: 0,
            sequence: VarInt(0),
        })
        .await
    }
}

/// One packet of a normalised timeline ([`LivingCrew::lines`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivingLine {
    /// Milliseconds since the crew's epoch.
    pub ms: u128,
    /// The server tick it was sent in, when the tick clock runs and the client tracks it (see
    /// [`LivingCrew::server_ticks`]).
    pub tick: Option<i64>,
    /// The packet name without `minecraft:` (`set_health`).
    pub packet: String,
    /// The normalised text (see [`LivingCrew::lines`]).
    pub text: String,
}

impl LivingCrew {
    /// Builds a scene with RCON once the crew is online: no chunk is loaded before the first
    /// join and a force-loaded chunk loads asynchronously, so a command whose area is "not
    /// loaded" is retried every 250 ms. Returns the answers.
    pub async fn build(&mut self, commands: &[&str]) -> Result<Vec<String>> {
        let mut answers = Vec::new();
        for command in commands {
            let mut answer = String::new();
            for _ in 0..BUILD_RETRIES {
                answer = self.rcon(command).await?;
                if !answer.contains("not loaded") {
                    break;
                }
                self.pump(Duration::from_millis(250)).await?;
            }
            answers.push(answer);
        }
        Ok(answers)
    }

    /// Full health again: instant health V, then [`HEAL_TICKS`] of `name`'s own ticks (past
    /// the 10-tick hurt window of an earlier hit) and a moment for their packets.
    ///
    /// # Errors
    /// Fails when `name`'s ticks are not counted for [`HEAL_STANDSTILL`].
    pub async fn heal(&mut self, name: &str) -> Result<()> {
        self.rcon(&format!("effect give {name} minecraft:instant_health 1 5"))
            .await?;
        let command = player_ticks_command(name);
        let start = parse_score(&self.rcon(&command).await?).unwrap_or(0);
        let (mut most, mut moved) = (0, Instant::now());
        loop {
            self.pump(CLIENT_TICK).await?;
            let counted = parse_score(&self.rcon(&command).await?).unwrap_or(0) - start;
            if counted >= HEAL_TICKS {
                break;
            }
            if counted > most {
                (most, moved) = (counted, Instant::now());
            } else if moved.elapsed() >= HEAL_STANDSTILL {
                bail!("heal {name}: {most} of {HEAL_TICKS} ticks counted and no more");
            }
        }
        self.pump(Duration::from_millis(100)).await
    }

    /// Pumps until `name` is dead (a `set_health` of 0 or less) or `timeout` elapses.
    pub async fn until_dead(&mut self, name: &str, timeout: Duration) -> Result<bool> {
        let index = self.index(name)?;
        self.pump_until(timeout, &mut |players| players[index].is_dead())
            .await
    }

    /// Pumps until the last `set_health` of `name` satisfies `done` or `timeout` elapses.
    pub async fn until_health(
        &mut self,
        name: &str,
        timeout: Duration,
        done: &dyn Fn(&SetHealth) -> bool,
    ) -> Result<bool> {
        let index = self.index(name)?;
        self.pump_until(timeout, &mut |players| {
            players[index].last_set_health().is_some_and(|h| done(&h))
        })
        .await
    }

    /// Respawns a dead `name` (the death screen's button) and pumps until it is alive and
    /// loaded again (or confirmed its position, with [`LoadedPolicy::Hold`]), then one more
    /// second.
    pub async fn respawn_and_load(&mut self, name: &str) -> Result<()> {
        let index = self.index(name)?;
        self.players[index].respawn().await?;
        let back = self
            .pump_until(Duration::from_secs(20), &mut |players| {
                let p = &players[index];
                !p.is_dead()
                    && p.confirmed_teleport
                    && (p.loaded_sent || p.loaded == LoadedPolicy::Hold)
            })
            .await?;
        if !back {
            bail!("{name} did not respawn within 20 s");
        }
        self.pump(Duration::from_secs(1)).await
    }

    /// The packets `name` received since `marks`, normalised for a comparison between two
    /// servers (M10 design §4): the noise of [`is_noise`] left out; entities other than the
    /// players named by spawn order (`E1`, `E2`, … for each `add_entity` since `marks`);
    /// sounds without the pitch where it is random (nor the volume where that is);
    /// `update_attributes`
    /// with its attributes sorted (Paper's order is a per-start hash order, D21); synched
    /// data without a player's client settings (`kept_data`; a packet left with nothing is
    /// dropped) with the effect
    /// particles sorted; items and orbs spawned without their random velocity; each run of
    /// consecutive `update_mob_effect`/`remove_mob_effect` lines sorted (Paper ticks a
    /// player's effects in hash-map order, D27); and each run of `remove_entities` sorted (a
    /// dead player's client loses every tracked entity in Paper's hash order).
    pub fn lines(&self, marks: &Marks, name: &str) -> Result<Vec<LivingLine>> {
        let index = self.index(name)?;
        let player = &self.players[index];
        let from = marks.0.get(index).copied().unwrap_or(0);
        let mut names = self.names();
        names.extend(self.clock.map(|clock| (clock, "clock".to_owned())));
        let mut spawned = 0;
        for packet in player.trace.packets.iter().skip(from) {
            if packet.state == State::Play
                && packet.id == cb::ADD_ENTITY
                && let Ok(a) = decode_exact::<AddEntity>(&packet.body)
                && !names.contains_key(&a.entity_id.0)
            {
                spawned += 1;
                names.insert(a.entity_id.0, format!("E{spawned}"));
            }
        }
        let own = player.entity_id();
        let ticks = match self.clock {
            Some(clock) => clock_ticks(&player.trace.packets, clock),
            None => Vec::new(),
        };
        let mut out: Vec<LivingLine> = Vec::new();
        for (i, packet) in player.trace.packets.iter().enumerate().skip(from) {
            if packet.state != State::Play || is_noise(packet.id) {
                continue;
            }
            let rest = match self.clock {
                Some(clock) => without_clock(packet, clock)?,
                None => Rest::Whole,
            };
            let packet = match &rest {
                Rest::Whole => packet,
                Rest::Nothing => continue,
                Rest::Part(part) => part,
            };
            let Some(text) = normalized_line(packet, own, &names, &self.damage_types) else {
                continue;
            };
            let ms = player
                .arrival(i)
                .map_or(0, |t| t.saturating_duration_since(self.epoch).as_millis());
            out.push(LivingLine {
                ms,
                tick: ticks.get(i).copied().flatten(),
                packet: packet.name().trim_start_matches("minecraft:").to_owned(),
                text,
            });
        }
        sort_runs(&mut out, &["update_mob_effect", "remove_mob_effect"]);
        sort_runs(&mut out, &["remove_entities"]);
        Ok(out)
    }

    /// [`LivingCrew::lines`] with one line per **value**: each kept synched data value of a
    /// `set_entity_data` becomes a line of its own (packet `set_entity_data/<index>`, text
    /// `<who> <index>=<value>`) and each attribute of an `update_attributes` too (packet
    /// `update_attributes/<attribute>`), so a comparison per value does not depend on how a
    /// server groups values into packets (Paper sends the effect particles one tick after the
    /// health, Plank may send them together).
    pub fn values(&self, marks: &Marks, name: &str) -> Result<Vec<LivingLine>> {
        let mut out = Vec::new();
        for line in self.lines(marks, name)? {
            match line.packet.as_str() {
                "set_entity_data" => {
                    let (who, rest) = split_who(&line.text, "set_entity_data ");
                    for value in split_values(rest, false) {
                        let index = value.split('=').next().unwrap_or("?");
                        out.push(LivingLine {
                            ms: line.ms,
                            tick: line.tick,
                            packet: format!("set_entity_data/{index}"),
                            text: format!("{who} {value}"),
                        });
                    }
                }
                "update_attributes" => {
                    let (who, rest) = split_who(&line.text, "update_attributes ");
                    for value in split_values(&format!("[{rest}]"), true) {
                        let attribute = value.split('=').next().unwrap_or("?");
                        out.push(LivingLine {
                            ms: line.ms,
                            tick: line.tick,
                            packet: format!("update_attributes/{attribute}"),
                            text: format!("{who} {value}"),
                        });
                    }
                }
                _ => out.push(line),
            }
        }
        Ok(out)
    }
}

/// `(who, rest)` of a normalised line `<prefix><who> <rest>`.
fn split_who<'a>(text: &'a str, prefix: &str) -> (&'a str, &'a str) {
    let body = text.strip_prefix(prefix).unwrap_or(text);
    body.split_once(' ').unwrap_or((body, ""))
}

/// The top-level values of a bracketed list `[a, b [x, y], c]` (commas inside nested
/// brackets, braces or parentheses do not split); with `attributes`, a list separated by
/// spaces (`a=1 [..] b=2 [..]`) where a value starts at each `name=` outside brackets.
fn split_values(list: &str, attributes: bool) -> Vec<String> {
    let inner = list
        .strip_prefix('[')
        .and_then(|l| l.strip_suffix(']'))
        .unwrap_or(list);
    let mut values = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    let chars: Vec<char> = inner.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth -= 1,
            _ => {}
        }
        let comma = c == ',' && depth == 0;
        // An attribute list: a space at depth 0 followed by `name=`.
        let attribute_break = attributes
            && c == ' '
            && depth == 0
            && chars[i + 1..]
                .iter()
                .take_while(|c| !matches!(c, ' ' | '[' | ','))
                .any(|c| *c == '=');
        if comma || attribute_break {
            if !current.trim().is_empty() {
                values.push(current.trim().to_owned());
            }
            current.clear();
        } else {
            current.push(c);
        }
        i += 1;
    }
    if !current.trim().is_empty() {
        values.push(current.trim().to_owned());
    }
    values
}

/// Sorts each run of consecutive packets of `kinds` by text (their times kept in place).
fn sort_runs(lines: &mut [LivingLine], kinds: &[&str]) {
    let is_effect = |l: &LivingLine| kinds.contains(&l.packet.as_str());
    let mut start = 0;
    while start < lines.len() {
        if !is_effect(&lines[start]) {
            start += 1;
            continue;
        }
        let mut end = start;
        while end < lines.len() && is_effect(&lines[end]) {
            end += 1;
        }
        let mut texts: Vec<(String, String)> = lines[start..end]
            .iter()
            .map(|l| (l.text.clone(), l.packet.clone()))
            .collect();
        texts.sort();
        for (line, (text, packet)) in lines[start..end].iter_mut().zip(texts) {
            line.text = text;
            line.packet = packet;
        }
        start = end;
    }
}

/// One packet as a normalised line (see [`LivingCrew::lines`]); `None` drops it.
#[allow(clippy::too_many_lines, reason = "one arm per normalised packet kind")]
pub fn normalized_line(
    packet: &Captured,
    own: i32,
    names: &BTreeMap<i32, String>,
    damage_types: &[String],
) -> Option<String> {
    let w = |id: i32| who(id, own, names);
    match packet.id {
        cb::SET_ENTITY_DATA => {
            let Ok(d) = decoded::<SetEntityData>(packet) else {
                return Some(render_line(packet, own, names, damage_types));
            };
            let values: Vec<String> = d
                .items
                .iter()
                .filter(|i| kept_data(i.index, is_player(d.entity_id.0, own, names)))
                .map(|i| {
                    let value = match &i.value {
                        EntityDataValue::Particles(list) => {
                            let mut texts: Vec<String> = list
                                .iter()
                                .map(|p| {
                                    crate::tick_cases::data_value_text(&EntityDataValue::Particle(
                                        p.clone(),
                                    ))
                                })
                                .collect();
                            texts.sort();
                            format!("[{}]", texts.join(", "))
                        }
                        other => crate::tick_cases::data_value_text(other),
                    };
                    format!("{}={value}", i.index)
                })
                .collect();
            if values.is_empty() {
                return None;
            }
            Some(format!(
                "set_entity_data {} [{}]",
                w(d.entity_id.0),
                values.join(", ")
            ))
        }
        cb::UPDATE_ATTRIBUTES => {
            let line = render_line(packet, own, names, damage_types);
            let Ok(u) = decoded::<UpdateAttributes>(packet) else {
                return Some(line);
            };
            let mut attributes: Vec<String> = u
                .attributes
                .iter()
                .map(|a| {
                    let mut modifiers: Vec<String> = a
                        .modifiers
                        .iter()
                        .map(|m| {
                            format!(
                                "{} {} op{}",
                                short(&m.id.to_string()),
                                m.amount,
                                m.operation.0
                            )
                        })
                        .collect();
                    modifiers.sort();
                    format!(
                        "{}={} [{}]",
                        entry("minecraft:attribute", a.attribute.0),
                        a.base,
                        modifiers.join(", ")
                    )
                })
                .collect();
            attributes.sort();
            Some(format!(
                "update_attributes {} {}",
                w(u.entity_id.0),
                attributes.join(" ")
            ))
        }
        cb::SOUND | cb::SOUND_ENTITY => {
            let line = render_line(packet, own, names, damage_types);
            let line = without_random_pitch(&line).to_owned();
            if RANDOM_VOLUME_SOUNDS.iter().any(|s| line.contains(s)) {
                return Some(
                    line.rsplit_once(" vol ")
                        .map_or(line.as_str(), |(head, _)| head)
                        .to_owned(),
                );
            }
            Some(line)
        }
        cb::ADD_ENTITY => {
            let Ok(a) = decoded::<AddEntity>(packet) else {
                return Some(render_line(packet, own, names, damage_types));
            };
            let kind = entry("minecraft:entity_type", a.entity_type.0);
            if kind == "item" || kind == "experience_orb" {
                return Some(format!(
                    "add_entity {} {kind} at ({:.2}, {:.2}, {:.2}){}",
                    w(a.entity_id.0),
                    a.x,
                    a.y,
                    a.z,
                    spawn_rotation(&kind, &a)
                ));
            }
            Some(render_line(packet, own, names, damage_types))
        }
        _ => Some(render_line(packet, own, names, damage_types)),
    }
}

/// The entity type of the tick clock.
const CLOCK_TYPE: &str = "minecraft:area_effect_cloud";

/// The clock's radius at its start.
const CLOCK_START: f32 = 1.0;

/// What the clock's radius grows by in a tick: a power of two, so every sum is exact up to the
/// largest radius of 32 (31,744 ticks, 26 minutes).
const CLOCK_STEP: f32 = 1.0 / 1024.0;

/// The synched data index of an area effect cloud's radius.
const CLOCK_RADIUS: u8 = 8;

/// The clock's tick in `packet`, when it carries the clock's radius.
fn clock_tick(packet: &Captured, clock: i32) -> Option<i64> {
    if packet.state != State::Play || packet.id != cb::SET_ENTITY_DATA {
        return None;
    }
    let data = decode_exact::<SetEntityData>(&packet.body).ok()?;
    if data.entity_id.0 != clock {
        return None;
    }
    data.items.iter().find_map(|i| match &i.value {
        EntityDataValue::Float(radius) if i.index == CLOCK_RADIUS => {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "an exact count of at most 31,744"
            )]
            let count = ((radius - CLOCK_START) / CLOCK_STEP).round() as i64;
            Some(count)
        }
        _ => None,
    })
}

/// The last tick of the clock in `packets`, unless the client lost the clock by its respawn.
fn last_clock_tick(packets: &[Captured], clock: i32) -> Option<i64> {
    packets
        .iter()
        .rev()
        .take_while(|p| p.state != State::Play || p.id != cb::RESPAWN)
        .find_map(|p| clock_tick(p, clock))
}

/// See [`LivingCrew::server_ticks`].
fn clock_ticks(packets: &[Captured], clock: i32) -> Vec<Option<i64>> {
    let mut tick = None;
    // The clients lose all entities with their body's removal: the tick stays known for the
    // removals themselves.
    let mut removed = false;
    packets
        .iter()
        .map(|packet| {
            if packet.state != State::Play {
                return tick;
            }
            if removed && packet.id != cb::REMOVE_ENTITIES {
                removed = false;
                tick = None;
            }
            match packet.id {
                cb::RESPAWN => tick = None,
                cb::REMOVE_ENTITIES => {
                    removed |= decode_exact::<RemoveEntities>(&packet.body)
                        .is_ok_and(|r| r.entity_ids.iter().any(|id| id.0 == clock));
                }
                cb::SET_ENTITY_DATA => tick = clock_tick(packet, clock).or(tick),
                _ => {}
            }
            tick
        })
        .collect()
}

/// What is left of a packet without the tick clock ([`without_clock`]).
enum Rest {
    /// It does not name the clock.
    Whole,
    /// It is about nothing else.
    Nothing,
    /// The packet without the clock's id.
    Part(Captured),
}

/// `packet` without the entity `clock`.
fn without_clock(packet: &Captured, clock: i32) -> Result<Rest> {
    let only = |id: i32| {
        if id == clock {
            Rest::Nothing
        } else {
            Rest::Whole
        }
    };
    match packet.id {
        cb::ADD_ENTITY => Ok(only(decode_exact::<AddEntity>(&packet.body)?.entity_id.0)),
        cb::SET_ENTITY_DATA => Ok(only(
            decode_exact::<SetEntityData>(&packet.body)?.entity_id.0,
        )),
        cb::REMOVE_ENTITIES => {
            let mut removed = decode_exact::<RemoveEntities>(&packet.body)?;
            let before = removed.entity_ids.len();
            removed.entity_ids.retain(|id| id.0 != clock);
            if removed.entity_ids.len() == before {
                return Ok(Rest::Whole);
            }
            if removed.entity_ids.is_empty() {
                return Ok(Rest::Nothing);
            }
            let mut body = Vec::new();
            removed.encode(&mut body)?;
            Ok(Rest::Part(Captured {
                state: packet.state,
                id: packet.id,
                body,
                version: packet.version,
            }))
        }
        _ => Ok(Rest::Whole),
    }
}

/// The [`server_tick_row`] entry of a packet whose server tick is not known.
const UNKNOWN_TICK: &str = "?";

/// The server ticks of `lines`, separated by spaces and counted from the first known one.
///
/// A client loses the tick clock with its own respawn, until the server sends it the entities
/// again: what it receives in between has no known server tick. With `own_respawn` those lines
/// show `?`; [`server_ticks_close`] then compares how many there are, but no time. Anywhere
/// else a line without a tick is an error.
pub fn server_tick_row(lines: &[LivingLine], own_respawn: bool) -> Result<String> {
    let first = lines.iter().find_map(|l| l.tick);
    let mut out: Vec<String> = Vec::new();
    for line in lines {
        match (line.tick, first) {
            (Some(tick), Some(first)) => out.push((tick - first).to_string()),
            _ if own_respawn => out.push(UNKNOWN_TICK.to_owned()),
            _ => bail!(
                "RUN ERROR, not a difference between the servers: no server tick known for {:?}",
                line.text
            ),
        }
    }
    Ok(out.join(" "))
}

/// Folds Paper's resend of a completed use's stack in the `set_equipment` values of one viewer,
/// in order: the entry before the last (the last is the change the completion causes).
///
/// Paper resends the used hand to the trackers just before it finishes a use, around the live
/// stack; its network thread writes the packet while the server thread shrinks that stack, so
/// the entry reads as the used stack or as that stack with one less (`=-` for the last one).
/// Only that second form is rewritten, as the used stack (the entry before it). Plank writes
/// the packet at once, so its values are left alone.
pub fn fold_used_stack_resend<S: AsRef<str> + Clone>(kind: Kind, entries: &mut [S]) {
    let n = entries.len();
    if kind == Kind::Paper && n >= 3 && is_shrunk(entries[n - 3].as_ref(), entries[n - 2].as_ref())
    {
        entries[n - 2] = entries[n - 3].clone();
    }
}

/// Whether `resend` is `used` (a `set_equipment … <slot>=<count> <item>…` line) shrunk by one:
/// the same slot emptied (`=-`) or the same stack with one less.
fn is_shrunk(used: &str, resend: &str) -> bool {
    let (Some((head, stack)), Some((resend_head, resend_stack))) =
        (used.split_once('='), resend.split_once('='))
    else {
        return false;
    };
    if head != resend_head {
        return false;
    }
    let Some((count, item)) = stack.split_once(' ') else {
        return false;
    };
    let Ok(count) = count.parse::<u32>() else {
        return false;
    };
    if count == 1 {
        return resend_stack == "-";
    }
    resend_stack == format!("{} {item}", count - 1)
}

/// The tick of each line after the first (milliseconds / 50, rounded).
pub fn tick_offsets(lines: &[LivingLine]) -> Vec<i64> {
    let Some(first) = lines.first().map(|l| l.ms) else {
        return Vec::new();
    };
    lines
        .iter()
        .map(|l| {
            let ms = i64::try_from(l.ms.saturating_sub(first)).unwrap_or(i64::MAX);
            (ms + 25) / 50
        })
        .collect()
}

/// Whether two tick lists (written as numbers separated by spaces) have the same length and
/// each pair differs by at most `slack` ticks plus 10 % of the larger value: the scripted
/// client's arrival jitter, and the script's own pauses (an RCON round trip) between two
/// events of one kind.
pub fn ticks_close(a: &str, b: &str, slack: i64) -> bool {
    let parse =
        |s: &str| -> Option<Vec<i64>> { s.split_whitespace().map(|t| t.parse().ok()).collect() };
    let (Some(a), Some(b)) = (parse(a), parse(b)) else {
        return false;
    };
    a.len() == b.len()
        && a.iter()
            .zip(&b)
            .all(|(x, y)| (x - y).abs() <= slack + x.abs().max(y.abs()) / 10)
}

/// Whether two rows of **server** ticks ([`server_tick_row`]) have the same length and no pair
/// differs by more than `slack`, however large the values are. Pairs with a `?` on a side are
/// left out, and the ticks count from the first pair known on both sides.
pub fn server_ticks_close(a: &str, b: &str, slack: i64) -> bool {
    let parse = |s: &str| -> Option<Vec<Option<i64>>> {
        s.split_whitespace()
            .map(|t| {
                if t == UNKNOWN_TICK {
                    Some(None)
                } else {
                    t.parse().ok().map(Some)
                }
            })
            .collect()
    };
    let (Some(a), Some(b)) = (parse(a), parse(b)) else {
        return false;
    };
    let mut pairs = a.iter().zip(&b).filter_map(|(x, y)| Some(((*x)?, (*y)?)));
    let Some((a0, b0)) = pairs.next() else {
        return a.len() == b.len();
    };
    a.len() == b.len() && pairs.all(|(x, y)| ((x - a0) - (y - b0)).abs() <= slack)
}

// =============================================================================================
// Rendering
// =============================================================================================

/// The `minecraft:damage_type` entries of the registry data a join received, in network order
/// (empty when the configuration phase is not in the trace).
pub fn damage_type_names(trace: &JoinTrace) -> Vec<String> {
    let id = plank_protocol::ids_26_3::configuration::clientbound::REGISTRY_DATA;
    trace
        .in_state(State::Configuration)
        .filter(|p| p.id == id)
        .filter_map(|p| decode_exact::<RegistryData>(&p.body).ok())
        .find(|r| r.registry.to_string() == "minecraft:damage_type")
        .map_or_else(Vec::new, |r| {
            r.entries.iter().map(|e| short(&e.id.to_string())).collect()
        })
}

fn short(name: &str) -> String {
    name.trim_start_matches("minecraft:").to_owned()
}

/// A built-in registry entry name (`minecraft:` dropped), or `#id`.
pub fn entry(registry: &str, id: i32) -> String {
    u32::try_from(id)
        .ok()
        .and_then(|id| plank_items::registry::entry_of(registry, id))
        .map_or_else(|| format!("#{id}"), short)
}

/// The name of a vanilla entity event id (`entity_event`), or the number.
pub fn entity_event_name(event: i8) -> String {
    let name = match event {
        2 => "hurt(legacy)",
        3 => "death",
        9 => "use_item_complete",
        24..=28 => return format!("op_level_{}", event - 24),
        29 => "shield_block",
        30 => "shield_break",
        35 => "totem",
        46 => "teleport_particles",
        47..=52 => return format!("equipment_break_{}", event - 47),
        60 => "death_smoke",
        67 => "drown_bubbles",
        _ => return event.to_string(),
    };
    format!("{event}:{name}")
}

fn who(id: i32, own: i32, names: &BTreeMap<i32, String>) -> String {
    if id == own {
        return "self".to_owned();
    }
    names.get(&id).cloned().unwrap_or_else(|| format!("#{id}"))
}

fn sound_name(sound: &SoundEventRef) -> String {
    match sound {
        SoundEventRef::Registry(id) => entry("minecraft:sound_event", *id),
        SoundEventRef::Direct { location, .. } => short(&location.to_string()),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn data_value(value: &EntityDataValue) -> String {
    match value {
        EntityDataValue::ItemStack(stack) => encoded_text(stack),
        other => short(&format!("{other:?}")),
    }
}

fn decoded<T: Decode>(packet: &Captured) -> Result<T> {
    Ok(decode_exact::<T>(&packet.body)?)
}

/// One packet as a timeline line (see the module documentation).
pub fn render_line(
    packet: &Captured,
    own: i32,
    names: &BTreeMap<i32, String>,
    damage_types: &[String],
) -> String {
    match try_render(packet, own, names, damage_types) {
        Ok(line) => line,
        Err(e) => format!("{} <{e:#}> {}", packet.name(), hex(&packet.body)),
    }
}

#[allow(clippy::too_many_lines, reason = "one arm per packet kind")]
fn try_render(
    packet: &Captured,
    own: i32,
    names: &BTreeMap<i32, String>,
    damage_types: &[String],
) -> Result<String> {
    let w = |id: i32| who(id, own, names);
    Ok(match packet.id {
        cb::SET_HEALTH => {
            let h: SetHealth = decoded(packet)?;
            format!(
                "set_health {} food {} sat {}",
                h.health, h.food.0, h.saturation
            )
        }
        cb::SET_EXPERIENCE => {
            let x: SetExperience = decoded(packet)?;
            format!(
                "set_experience progress {} level {} total {}",
                x.progress, x.level.0, x.total.0
            )
        }
        cb::DAMAGE_EVENT => {
            let d: DamageEvent = decoded(packet)?;
            let ty = usize::try_from(d.source_type.0)
                .ok()
                .and_then(|i| damage_types.get(i))
                .cloned()
                .unwrap_or_else(|| format!("#{}", d.source_type.0));
            let mut line = format!("damage_event {} type {ty}", w(d.entity_id.0));
            if let Some(c) = d.source_cause_id.0 {
                let _ = write!(line, " cause {}", w(c));
            }
            if let Some(c) = d.source_direct_id.0 {
                let _ = write!(line, " direct {}", w(c));
            }
            if let Some(p) = d.source_position {
                let _ = write!(line, " pos ({:.2}, {:.2}, {:.2})", p.x, p.y, p.z);
            }
            line
        }
        cb::HURT_ANIMATION => {
            let h: HurtAnimation = decoded(packet)?;
            format!("hurt_animation {} yaw {}", w(h.entity_id.0), h.yaw)
        }
        cb::ENTITY_EVENT => {
            let e: EntityEvent = decoded(packet)?;
            format!(
                "entity_event {} {}",
                w(e.entity_id),
                entity_event_name(e.event)
            )
        }
        cb::PLAYER_COMBAT_KILL => {
            let k: PlayerCombatKill = decoded(packet)?;
            format!(
                "player_combat_kill {} {}",
                w(k.player_id.0),
                short(&k.message.to_json().to_string())
            )
        }
        cb::PLAYER_COMBAT_ENTER => "player_combat_enter".to_owned(),
        cb::PLAYER_COMBAT_END => {
            let e: PlayerCombatEnd = decoded(packet)?;
            format!("player_combat_end {}", e.duration.0)
        }
        cb::RESPAWN => {
            let r: Respawn = packet.decode_spawn_form()?;
            let death = r
                .spawn
                .last_death_location
                .as_ref()
                .map(|g| format!("{} {:?}", short(&g.dimension.to_string()), g.pos));
            format!(
                "respawn {} type {} mode {} prev {:?} death {death:?} keep {}",
                short(&r.spawn.dimension.to_string()),
                r.spawn.dimension_type.0,
                r.spawn.game_mode.0,
                r.spawn.previous_game_mode.0,
                r.data_to_keep
            )
        }
        cb::UPDATE_MOB_EFFECT => {
            let e: UpdateMobEffect = decoded(packet)?;
            format!(
                "update_mob_effect {} {} amp {} dur {} flags {:04b}",
                w(e.entity_id.0),
                entry("minecraft:mob_effect", e.effect.0),
                e.amplifier.0,
                e.duration.0,
                e.flags
            )
        }
        cb::REMOVE_MOB_EFFECT => {
            let e: RemoveMobEffect = decoded(packet)?;
            format!(
                "remove_mob_effect {} {}",
                w(e.entity_id.0),
                entry("minecraft:mob_effect", e.effect.0)
            )
        }
        cb::COOLDOWN => {
            let c: Cooldown = decoded(packet)?;
            format!("cooldown {} {}", short(&c.group.to_string()), c.duration.0)
        }
        cb::GAME_EVENT => {
            let g: GameEvent = decoded(packet)?;
            format!("game_event {} {}", g.event, g.param)
        }
        cb::PLAYER_POSITION => {
            let p: PlayerPosition = decoded(packet)?;
            format!(
                "player_position ({:.4}, {:.4}, {:.4}) yaw {} pitch {} rel {:#x}",
                p.x, p.y, p.z, p.yaw, p.pitch, p.relative
            )
        }
        cb::SET_DEFAULT_SPAWN_POSITION => {
            let s: SetDefaultSpawnPosition = decoded(packet)?;
            format!(
                "set_default_spawn_position {} {:?} yaw {} pitch {}",
                short(&s.dimension.to_string()),
                s.pos,
                s.yaw,
                s.pitch
            )
        }
        cb::CHANGE_DIFFICULTY => {
            let d: ChangeDifficulty = decoded(packet)?;
            format!("change_difficulty {} locked {}", d.difficulty.0, d.locked)
        }
        cb::PLAYER_ABILITIES => {
            let a: PlayerAbilities = decoded(packet)?;
            format!("player_abilities flags {:#x}", a.flags)
        }
        cb::UPDATE_ATTRIBUTES => {
            let u: UpdateAttributes = decoded(packet)?;
            let attributes: Vec<String> = u
                .attributes
                .iter()
                .map(|a| {
                    let modifiers: Vec<String> = a
                        .modifiers
                        .iter()
                        .map(|m| {
                            format!(
                                "{} {} op{}",
                                short(&m.id.to_string()),
                                m.amount,
                                m.operation.0
                            )
                        })
                        .collect();
                    let name = entry("minecraft:attribute", a.attribute.0);
                    if modifiers.is_empty() {
                        format!("{name}={}", a.base)
                    } else {
                        format!("{name}={} [{}]", a.base, modifiers.join(", "))
                    }
                })
                .collect();
            format!(
                "update_attributes {} {}",
                w(u.entity_id.0),
                attributes.join(" ")
            )
        }
        cb::SET_ENTITY_DATA => {
            if let Ok(d) = decoded::<SetEntityData>(packet) {
                let values: Vec<String> = d
                    .items
                    .iter()
                    .map(|i| format!("{}={}", i.index, data_value(&i.value)))
                    .collect();
                format!(
                    "set_entity_data {} [{}]",
                    w(d.entity_id.0),
                    values.join(", ")
                )
            } else {
                let mut input = packet.body.as_slice();
                let id = VarInt::decode(&mut input).map_or(-1, |v| v.0);
                format!("set_entity_data {} <raw {}>", w(id), hex(input))
            }
        }
        cb::SOUND => {
            let s: Sound = decoded(packet)?;
            format!(
                "sound {} src {} at ({}, {}, {}) vol {} pitch {:.3}",
                sound_name(&s.sound),
                s.source.0,
                f64::from(s.x) / 8.0,
                f64::from(s.y) / 8.0,
                f64::from(s.z) / 8.0,
                s.volume,
                s.pitch
            )
        }
        cb::SOUND_ENTITY => {
            let s: SoundEntity = decoded(packet)?;
            format!(
                "sound_entity {} {} src {} vol {} pitch {:.3}",
                sound_name(&s.sound),
                w(s.entity_id.0),
                s.source.0,
                s.volume,
                s.pitch
            )
        }
        cb::ADD_ENTITY => {
            let a: AddEntity = decoded(packet)?;
            let kind = entry("minecraft:entity_type", a.entity_type.0);
            format!(
                "add_entity {} {kind} at ({:.3}, {:.3}, {:.3}) vel ({:.3}, {:.3}, {:.3}){}",
                w(a.entity_id.0),
                a.x,
                a.y,
                a.z,
                a.velocity.0.x,
                a.velocity.0.y,
                a.velocity.0.z,
                spawn_rotation(&kind, &a)
            )
        }
        cb::REMOVE_ENTITIES => {
            let r: RemoveEntities = decoded(packet)?;
            let ids: Vec<String> = r.entity_ids.iter().map(|id| w(id.0)).collect();
            format!("remove_entities [{}]", ids.join(", "))
        }
        cb::SET_ENTITY_MOTION => {
            let m: SetEntityMotion = decoded(packet)?;
            format!(
                "set_entity_motion {} ({:.4}, {:.4}, {:.4})",
                w(m.entity_id.0),
                m.velocity.0.x,
                m.velocity.0.y,
                m.velocity.0.z
            )
        }
        ADD_ENTITY_MOTION => {
            let m: AddEntityMotion = decoded(packet)?;
            format!(
                "add_entity_motion {} ({:.4}, {:.4}, {:.4})",
                w(m.entity_id.0),
                m.impulse.0.x,
                m.impulse.0.y,
                m.impulse.0.z
            )
        }
        cb::TAKE_ITEM_ENTITY => {
            let t: TakeItemEntity = decoded(packet)?;
            format!(
                "take_item_entity {} by {} amount {}",
                w(t.item_id.0),
                w(t.player_id.0),
                t.amount.0
            )
        }
        cb::SET_EQUIPMENT => {
            let e = stacks::decode_set_equipment(&packet.body)?;
            let entries: Vec<String> = e
                .entries
                .iter()
                .map(|x| format!("{}={}", x.slot, encoded_text(&x.stack)))
                .collect();
            format!("set_equipment {} {}", w(e.entity_id.0), entries.join(" "))
        }
        cb::CONTAINER_SET_SLOT => {
            let s = stacks::decode_container_set_slot(&packet.body)?;
            format!(
                "container_set_slot w{} slot {} {}",
                s.container_id.0,
                s.slot,
                encoded_text(&s.stack)
            )
        }
        cb::SET_PLAYER_INVENTORY => {
            let s = stacks::decode_set_player_inventory(&packet.body)?;
            format!(
                "set_player_inventory {} {}",
                s.slot.0,
                encoded_text(&s.stack)
            )
        }
        cb::CONTAINER_SET_CONTENT => {
            let c = stacks::decode_container_set_content(&packet.body)?;
            let filled: Vec<String> = c
                .items
                .iter()
                .enumerate()
                .filter(|(_, s)| s.as_bytes().first().is_none_or(|b| *b != 0))
                .map(|(i, s)| format!("{i}:{}", encoded_text(s)))
                .collect();
            format!(
                "container_set_content w{} [{}] carried {}",
                c.container_id.0,
                filled.join(", "),
                encoded_text(&c.carried)
            )
        }
        cb::SET_HELD_SLOT => {
            let s: SetHeldSlot = decoded(packet)?;
            format!("set_held_slot {}", s.slot.0)
        }
        cb::CONTAINER_CLOSE => {
            let c: ContainerClose = decoded(packet)?;
            format!("container_close w{}", c.container_id.0)
        }
        cb::SYSTEM_CHAT => {
            let m = SystemMessage::from_body(&packet.body)?;
            format!(
                "{} [{}] {}",
                if m.overlay { "overlay" } else { "chat" },
                m.translate_key().unwrap_or("-"),
                m.plain()
            )
        }
        cb::BLOCK_UPDATE => {
            let b: BlockUpdate = decoded(packet)?;
            format!(
                "block_update ({}, {}, {}) {}",
                b.pos.x,
                b.pos.y,
                b.pos.z,
                crate::blocks_cases::state_name(b.state.0)
            )
        }
        cb::LEVEL_EVENT => {
            let e: LevelEvent = decoded(packet)?;
            format!(
                "level_event {} ({}, {}, {}) data {}",
                e.event, e.pos.x, e.pos.y, e.pos.z, e.data
            )
        }
        cb::ANIMATE => {
            let a: Animate = decoded(packet)?;
            format!("animate {} {}", w(a.entity_id.0), a.action)
        }
        cb::DISCONNECT => format!(
            "disconnect {}",
            crate::client::Kicked::from_body(State::Play, &packet.body).reason
        ),
        _ => packet.name().to_owned(),
    })
}

/// Whether an error is the client's own read timeout (no packet for 20 s).
fn is_read_timeout(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(<dyn std::error::Error>::is::<tokio::time::error::Elapsed>)
}

/// Polls every future to completion on the current task; outputs in input order.
async fn join_all<F: Future>(futures: impl IntoIterator<Item = F>) -> Vec<F::Output> {
    let mut futures: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = std::iter::repeat_with(|| None)
        .take(futures.len())
        .collect();
    std::future::poll_fn(|cx| {
        let mut done = true;
        for (future, output) in futures.iter_mut().zip(outputs.iter_mut()) {
            if output.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *output = Some(value),
                    Poll::Pending => done = false,
                }
            }
        }
        if done { Poll::Ready(()) } else { Poll::Pending }
    })
    .await;
    outputs.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use plank_protocol::encode_packet;

    use super::*;

    fn captured<P: Packet + Encode>(packet: &P) -> Captured {
        // `encode_packet` writes the canonical id first; the body is canonical, the trace id is
        // the 26.3 session's.
        let framed = encode_packet(packet).unwrap();
        let mut input = framed.as_slice();
        let canonical_id = VarInt::decode(&mut input).unwrap().0;
        let name =
            plank_protocol::version_ids::table(plank_data::version::NAME, "play", "clientbound")
                .unwrap()
                .name_of(canonical_id)
                .unwrap();
        let id = plank_protocol::version_ids::table("26.3", "play", "clientbound")
            .unwrap()
            .id_of(name)
            .unwrap();
        Captured {
            state: State::Play,
            id,
            body: input.to_vec(),
            version: plank_data::GameVersion::V26_3,
        }
    }

    fn clock_radius(id: i32, radius: f32) -> Captured {
        captured(&SetEntityData {
            entity_id: VarInt(id),
            items: vec![play::EntityDataItem {
                index: CLOCK_RADIUS,
                value: EntityDataValue::Float(radius),
            }],
        })
    }

    fn removed(ids: &[i32]) -> Captured {
        captured(&RemoveEntities {
            entity_ids: ids.iter().copied().map(VarInt).collect(),
        })
    }

    #[test]
    fn the_resend_fold_changes_only_papers_shrunk_resend() {
        const USED: &str = "set_equipment Alpha 0=4 bread";
        const LEFT: &str = "set_equipment Alpha 0=3 bread";
        let fold = |kind, entries: &[&'static str]| {
            let mut entries = entries.to_vec();
            fold_used_stack_resend(kind, &mut entries);
            entries
        };
        assert_eq!(fold(Kind::Paper, &[USED, LEFT, LEFT]), [USED, USED, LEFT]);
        let last = "set_equipment Alpha 0=1 potion";
        let (empty, bottle) = (
            "set_equipment Alpha 0=-",
            "set_equipment Alpha 0=1 glass_bottle",
        );
        assert_eq!(
            fold(Kind::Paper, &[last, empty, bottle]),
            [last, last, bottle]
        );
        let kept: [&[&str]; 5] = [
            &[USED, USED, LEFT],
            &[USED, LEFT],
            &[USED, "set_equipment Alpha 0=3 apple", LEFT],
            &[USED, "set_equipment Alpha 0=2 bread", LEFT],
            &[USED, "set_equipment Alpha 1=3 bread", LEFT],
        ];
        for entries in kept {
            assert_eq!(fold(Kind::Paper, entries), entries);
        }
        assert_eq!(fold(Kind::Plank, &[USED, LEFT, LEFT]), [USED, LEFT, LEFT]);
    }

    #[test]
    fn the_tick_clock_stamps_packets_by_its_last_radius() {
        let health = captured(&SetHealth {
            health: 20.0,
            food: VarInt(20),
            saturation: 5.0,
        });
        let packets = [
            health.clone(),
            clock_radius(9, CLOCK_START + CLOCK_STEP * 3.0),
            health.clone(),
            // Another cloud, then the largest count.
            clock_radius(8, 2.0),
            clock_radius(9, 32.0),
            removed(&[4, 9]),
            removed(&[5]),
            health.clone(),
        ];
        assert_eq!(
            clock_ticks(&packets, 9),
            [
                None,
                Some(3),
                Some(3),
                Some(3),
                Some(31_744),
                Some(31_744),
                Some(31_744),
                None
            ]
        );
        assert_eq!(last_clock_tick(&packets[..4], 9), Some(3));
        assert!(matches!(without_clock(&health, 9), Ok(Rest::Whole)));
        assert!(matches!(without_clock(&packets[3], 9), Ok(Rest::Whole)));
        assert!(matches!(without_clock(&packets[1], 9), Ok(Rest::Nothing)));
        assert!(matches!(
            without_clock(&removed(&[9]), 9),
            Ok(Rest::Nothing)
        ));
        let Ok(Rest::Part(rest)) = without_clock(&packets[5], 9) else {
            panic!("the other removed entity stays");
        };
        assert_eq!(rest.body, removed(&[4]).body);
    }

    #[test]
    fn server_ticks_have_no_share_of_the_value() {
        assert!(ticks_close("0 100", "0 112", 2));
        assert!(!server_ticks_close("0 100", "0 102", 1));
        assert!(server_ticks_close("0 100", "0 101", 1));
        assert!(!server_ticks_close("0 1", "0", 1));
        // Unknown ticks: their number counts, the rest from the first pair known on both sides.
        assert!(server_ticks_close("? ?", "? ?", 0));
        assert!(!server_ticks_close("? ?", "?", 0));
        assert!(server_ticks_close("? 0 5", "0 3 8", 0));
        assert!(!server_ticks_close("? 0 5", "0 3 9", 0));
        let line = |tick| LivingLine {
            ms: 0,
            tick,
            packet: String::new(),
            text: String::new(),
        };
        let lines = [line(None), line(Some(7)), line(Some(9))];
        assert_eq!(server_tick_row(&lines, true).unwrap(), "? 0 2");
        assert!(server_tick_row(&lines, false).is_err());
    }

    #[test]
    fn living_packets_render_with_names() {
        let names = BTreeMap::from([(7, "Bravo".to_owned())]);
        let types = vec!["generic".to_owned(), "fall".to_owned()];
        let health = captured(&SetHealth {
            health: 13.5,
            food: VarInt(20),
            saturation: 5.0,
        });
        assert_eq!(
            render_line(&health, 3, &names, &types),
            "set_health 13.5 food 20 sat 5"
        );
        let damage = captured(&DamageEvent {
            entity_id: VarInt(3),
            source_type: VarInt(1),
            source_cause_id: play::OptionalVarInt(Some(7)),
            source_direct_id: play::OptionalVarInt(None),
            source_position: None,
        });
        assert_eq!(
            render_line(&damage, 3, &names, &types),
            "damage_event self type fall cause Bravo"
        );
        let event = captured(&EntityEvent {
            entity_id: 7,
            event: 35,
        });
        assert_eq!(
            render_line(&event, 3, &names, &types),
            "entity_event Bravo 35:totem"
        );
    }

    #[test]
    fn noise_is_left_out_and_living_packets_are_kept() {
        assert!(is_noise(cb::KEEP_ALIVE));
        assert!(is_noise(cb::LEVEL_CHUNK_WITH_LIGHT));
        assert!(!is_noise(cb::SET_HEALTH));
        assert!(is_living_packet(cb::RESPAWN));
        assert!(!is_living_packet(cb::LEVEL_CHUNK_WITH_LIGHT));
    }

    #[test]
    fn only_a_players_client_settings_are_left_out() {
        let names = BTreeMap::from([
            (2, "Bravo".to_owned()),
            (3, "E1".to_owned()),
            (4, "clock".to_owned()),
        ]);
        assert!(is_player(1, 1, &names) && is_player(2, 1, &names));
        assert!(!is_player(3, 1, &names) && !is_player(4, 1, &names));
        assert!(!is_player(9, 1, &names));
        // Arrows, stingers, the sleeping position and the score are kept.
        for index in [12, 13, 14, 18] {
            assert!(kept_data(index, true), "{index}");
        }
        assert!(!kept_data(15, true) && !kept_data(16, true));
        assert!(kept_data(15, false) && kept_data(16, false));
    }

    #[test]
    fn values_split_at_the_top_level_only() {
        assert_eq!(
            split_values(
                "[8=1 bread {damage=Int(2), x=y}, 9=20f, 10=[a #1, b #2]]",
                false
            ),
            ["8=1 bread {damage=Int(2), x=y}", "9=20f", "10=[a #1, b #2]"]
        );
        assert_eq!(
            split_values(
                "[armor=0 [armor.boots 3 op0, armor.helmet 3 op0] max_health=20 []]",
                true
            ),
            [
                "armor=0 [armor.boots 3 op0, armor.helmet 3 op0]",
                "max_health=20 []"
            ]
        );
    }

    #[test]
    fn unknown_entity_events_render_as_numbers() {
        assert_eq!(entity_event_name(60), "60:death_smoke");
        assert_eq!(entity_event_name(28), "op_level_4");
        assert_eq!(entity_event_name(100), "100");
    }
}
