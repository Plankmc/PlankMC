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
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::configuration::RegistryData;
use plank_protocol::packets::play::{
    self, AcceptTeleportation, AddEntity, Animate, BlockUpdate, ChangeDifficulty, ChatCommand,
    ChunkBatchReceived, ClientCommand, ClientCommandAction, ContainerClose, Cooldown, DamageEvent,
    EntityDataValue, EntityEvent, GameEvent, HurtAnimation, InteractionHand, LevelEvent,
    PlayerAbilities, PlayerAction, PlayerActionKind, PlayerCombatEnd, PlayerCombatKill,
    PlayerInput, PlayerLoaded, PlayerPosition, RemoveEntities, RemoveMobEffect, Respawn,
    SetCarriedItem, SetDefaultSpawnPosition, SetEntityData, SetEntityMotion, SetExperience,
    SetHealth, SetHeldSlot, Sound, SoundEntity, SoundEventRef, TakeItemEntity, UpdateAttributes,
    UpdateMobEffect, UseItem, UseItemOn,
};
use plank_protocol::types::{BlockHitResult, BoundedString, VarInt};
use plank_protocol::{Decode, Encode, Packet, State, decode_exact};
use plank_types::BlockPos;

use crate::client::{Captured, JoinTrace, KnownPacks, SystemMessage, TestClient, teleported};
use crate::inventory_cases::encoded_text;
use crate::rcon::Rcon;
use crate::stacks;
pub use crate::tick_cases::Kind;
use crate::tick_cases::{OPERATOR_LEVEL, TickServer};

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

/// The players of one server, pumped together (see the module documentation).
pub struct LivingCrew {
    players: Vec<LivingPlayer>,
    rcon: Option<Rcon>,
    epoch: Instant,
    damage_types: Vec<String>,
}

impl LivingCrew {
    /// Joins `names` in order (each waits for permission level 4 when it is an operator of
    /// `server`, and for its `player_loaded`), then pumps everyone for a second.
    pub async fn join(server: &TickServer, names: &[&str]) -> Result<Self> {
        let rcon = server.connect()?;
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
        player.on_ground = true;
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
        self.teleport(name, x, top, z).await?;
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

    fn index(&self, name: &str) -> Result<usize> {
        self.players
            .iter()
            .position(|p| p.name == name)
            .with_context(|| format!("no player {name}"))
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
// Rendering
// =============================================================================================

/// The `minecraft:damage_type` entries of the registry data a join received, in network order
/// (empty when the configuration phase is not in the trace).
pub fn damage_type_names(trace: &JoinTrace) -> Vec<String> {
    let id = plank_protocol::ids::configuration::clientbound::REGISTRY_DATA;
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
            let r: Respawn = decoded(packet)?;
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
            format!(
                "add_entity {} {} at ({:.3}, {:.3}, {:.3}) vel ({:.3}, {:.3}, {:.3})",
                w(a.entity_id.0),
                entry("minecraft:entity_type", a.entity_type.0),
                a.x,
                a.y,
                a.z,
                a.velocity.0.x,
                a.velocity.0.y,
                a.velocity.0.z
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
        // `encode_packet` writes the id first; the captured body is what follows it.
        let framed = encode_packet(packet).unwrap();
        let mut input = framed.as_slice();
        let id = VarInt::decode(&mut input).unwrap().0;
        Captured {
            state: State::Play,
            id,
            body: input.to_vec(),
        }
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
    fn unknown_entity_events_render_as_numbers() {
        assert_eq!(entity_event_name(60), "60:death_smoke");
        assert_eq!(entity_event_name(28), "op_level_4");
        assert_eq!(entity_event_name(100), "100");
    }
}
