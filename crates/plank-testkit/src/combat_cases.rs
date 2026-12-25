//! Real-time melee scripts for the M10 combat suites (M10 design §3 W0b X3, D21, D35–D38; spikes
//! S16–S21 in `reference/m10-research/spikes-m10.md`).
//!
//! Players are never frozen (`/tick freeze` stops entities and blocks, not players), so combat
//! scenarios run at real time: the script places two to five operator clients at exact positions
//! and rotations, sends attack, punch, interact, hotbar, sprint, drop, move, item use, release,
//! STAB, hand-swap and shift-click packets, and records what every client receives until the
//! server has handled what was sent and then run [`COMBAT_QUIET_TICKS`] ticks without a combat
//! packet.
//!
//! * [`CombatServer`] is a [`TickServer`] (a throwaway Paper or an in-process Plank, flat, no
//!   structures, no mobs, every player an operator) with the combat rules on top: difficulty
//!   normal (or the setup's), `natural_health_regeneration false` (health only changes by the
//!   scenario), `pvp true`, `log_admin_commands false` (RCON commands are not echoed to the
//!   operators' chat), and the shared tick-harness rules (`random_tick_speed 0`, clear weather,
//!   the world spawn at (0, -60, 0)).
//! * [`CombatScript`] joins the players as operators and waits until each may act.
//!   [`CombatScript::place`] teleports a player with RCON `tp` to an exact position, yaw and pitch,
//!   waits for the teleport to be confirmed and sends one on-ground move there (servers only learn
//!   `on_ground` from moves). [`CombatScript::act`] runs a list of [`Act`]s in order (packets sent
//!   at once unless an [`Act::Wait`] separates them; every client is read while waiting) and
//!   records every client's packets, as a [`CombatRecord`], until the server has handled them
//!   (each client's `block_entity_tag_query` is answered) and no combat packet arrived for the
//!   quiet ticks. The ticks are the players' play time, read over RCON from the objective
//!   `plank_ticks`; an `attack` and a `punch` that follow each other leave in one write (which
//!   does not promise that the server handles them in one tick, see [`CombatScript::act`]).
//! * [`render_packet`] turns one clientbound packet into a line: `damage_event`, `hurt_animation`,
//!   `set_health`, `entity_event`, `set_entity_motion`, `sound`, `sound_entity`, `animate`,
//!   `swing_animation`, `level_particles`, `update_attributes`, `set_entity_data`,
//!   `set_equipment`, inventory slots, mob effects, teleports, chat and kicks. Entities are named
//!   after the players (or `<type>#<id>` for entities the clients saw spawn).
//!
//! A kick (an invalid attack target, Paper's self-interaction kick) ends that player's
//! connection; the record keeps the reason and [`CombatScript::rejoin`] brings the player back.
//!
//! ```no_run
//! # async fn demo() -> anyhow::Result<()> {
//! use plank_testkit::combat_cases::{Act, CombatScript, CombatServer, CombatSetup, Kind};
//!
//! let server = CombatServer::start(Kind::Paper, &CombatSetup::default())?;
//! let mut script = CombatScript::start(&server).await?;
//! script.place("Attacker", [0.5, -60.0, 0.5], -90.0, 0.0).await?;
//! script.place("Victim", [2.5, -60.0, 0.5], 90.0, 0.0).await?;
//! let victim = script.id("Victim")?;
//! let record = script
//!     .act("hit", &[Act::attack("Attacker", victim), Act::punch("Attacker")])
//!     .await?;
//! println!("{}", record.text());
//! # Ok(())
//! # }
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::Poll;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    self, AddEntity, AddEntityMotion, Animate, Attack, ClickType, ClientTickEnd, ContainerSetSlot,
    Cooldown, DamageEvent, EntityDataValue, EntityEvent, Explode, HurtAnimation, Interact,
    InteractionHand, LevelEvent, LevelParticles, ParticleOptions, PlayerAction, PlayerActionKind,
    PlayerCommand, PlayerPosition, Punch, RemoveEntities, RemoveMobEffect, SetEntityData,
    SetEntityMotion, SetHealth, SetPlayerInventory, Sound, SoundEntity, SoundEventRef,
    SwingAnimation, UpdateAttributes, UpdateMobEffect, UseItem, move_flags, player_command_action,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_protocol::{Decode, State, decode_exact};
use plank_types::{BlockPos, Vec3};

use crate::blocks_cases::OWN_QUERY_IDS;
use crate::client::{ADD_ENTITY_MOTION, Captured, Kicked, LoginOptions, Session, SystemMessage};
use crate::comparison_rules::{spawn_rotation, without_random_pitch};
use crate::interaction::Click;
pub use crate::inventory_cases::Kind;
use crate::inventory_cases::{Row, clip, encoded_text};
use crate::rcon::{Rcon, RconTarget};
use crate::stacks;
use crate::tick_cases::{OPERATOR_LEVEL, TICK_OBJECTIVE, TickServer, TickSetup, session_handled};

/// How many server ticks in which no client receives a combat packet end an action (400 ms at
/// 20 ticks a second), counted from when the server has handled everything the clients sent. A
/// hit's packets all leave within the tick that handles the attack and the next tracker pass
/// (two ticks); the rest is margin. Ticks and not wall time: a server that is held up, runs
/// late or catches up ends its record at the same point as one that keeps time.
pub const COMBAT_QUIET_TICKS: u32 = 8;

/// How long the players' tick counters may stand still before the game time is asked too: a
/// dead player whose body has left its level has no tick of its own.
const COUNTER_STANDSTILL: Duration = Duration::from_secs(1);

/// How long every client is read between two looks at the server's tick count.
const END_POLL: Duration = Duration::from_millis(10);

/// The longest an action may keep sending combat packets, and the longest the server may take
/// to answer that it has handled them.
pub const COMBAT_MAX: Duration = Duration::from_secs(10);

/// How long [`CombatScript::place`] waits for the teleport to be confirmed.
const PLACE_TIMEOUT: Duration = Duration::from_secs(10);

// =============================================================================================
// Servers
// =============================================================================================

/// Settings of a [`CombatServer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombatSetup {
    /// The players, all operators, joined in this order.
    pub players: Vec<String>,
    /// The `difficulty` command's argument (`peaceful`, `easy`, `normal`, `hard`).
    pub difficulty: String,
    /// View and simulation distance.
    pub view_distance: u8,
    /// The game version both servers run (26.3 unless a 26.4 comparison asks).
    pub version: plank_data::GameVersion,
}

impl Default for CombatSetup {
    /// Attacker, Victim and Observer at difficulty normal, view distance 4.
    fn default() -> Self {
        Self {
            players: ["Attacker", "Victim", "Observer"]
                .map(str::to_owned)
                .to_vec(),
            difficulty: "normal".to_owned(),
            view_distance: 4,
            version: plank_data::GameVersion::default(),
        }
    }
}

impl CombatSetup {
    /// The same setup with these players (all operators, joined in this order).
    #[must_use]
    pub fn with_players(mut self, names: &[&str]) -> Self {
        self.players = names.iter().map(|&n| n.to_owned()).collect();
        self
    }
}

/// A server for a combat script (see the module documentation).
pub struct CombatServer {
    tick: TickServer,
    players: Vec<String>,
}

impl CombatServer {
    /// Starts a server of `kind` with the tick harness's world rules and the combat rules.
    pub fn start(kind: Kind, setup: &CombatSetup) -> Result<Self> {
        let names: Vec<&str> = setup.players.iter().map(String::as_str).collect();
        let tick_setup = TickSetup {
            version: setup.version,
            ..TickSetup::default()
        }
        .with_operators(&names)
        .with_distances(setup.view_distance, setup.view_distance);
        let tick = TickServer::start(kind, &tick_setup)?;
        let mut rcon = tick.connect()?;
        let difficulty = format!("difficulty {}", setup.difficulty);
        for rule in [
            difficulty.as_str(),
            "gamerule natural_health_regeneration false",
            "gamerule pvp true",
            // RCON commands are not echoed to the operators' chat.
            "gamerule log_admin_commands false",
        ] {
            let answer = rcon.command(rule)?;
            println!("{kind:?} `{rule}`: {}", answer.trim());
        }
        Ok(Self {
            tick,
            players: setup.players.clone(),
        })
    }

    /// Which server this is.
    pub fn kind(&self) -> Kind {
        self.tick.kind()
    }

    /// The game address.
    pub fn addr(&self) -> SocketAddr {
        self.tick.addr()
    }

    /// The remote console of the server.
    pub fn rcon_target(&self) -> Result<RconTarget> {
        self.tick.rcon_target()
    }

    /// A connected remote console.
    pub fn connect(&self) -> Result<Rcon> {
        self.tick.connect()
    }

    /// The underlying tick server (its Paper container, its saved chunks).
    pub fn tick_server(&self) -> &TickServer {
        &self.tick
    }

    /// The players of the setup, in join order.
    pub fn players(&self) -> &[String] {
        &self.players
    }

    /// Stops the server (see [`TickServer::stop`]); the world is dropped.
    pub fn stop(self) -> Result<()> {
        drop(self.tick.stop()?);
        Ok(())
    }
}

// =============================================================================================
// Actions
// =============================================================================================

/// One step of [`CombatScript::act`].
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    /// `attack` on an entity id.
    Attack {
        /// The attacking player.
        who: String,
        /// The target's entity id.
        target: i32,
    },
    /// `punch` (the swing of an empty left click, and the swing after an attack).
    Punch {
        /// The swinging player.
        who: String,
    },
    /// `interact` on an entity id.
    Interact {
        /// The interacting player.
        who: String,
        /// The target's entity id.
        target: i32,
        /// The hand.
        hand: InteractionHand,
        /// Where the look ray hit the target (relative to the target's position).
        location: [f64; 3],
        /// The secondary-action (sneak) flag.
        sneak: bool,
    },
    /// `set_carried_item`.
    Hotbar {
        /// The player.
        who: String,
        /// The hotbar slot (0..=8).
        slot: i16,
    },
    /// `player_command` start or stop sprinting.
    Sprint {
        /// The player.
        who: String,
        /// Start (`true`) or stop.
        start: bool,
    },
    /// `player_action` drop one item (or the whole stack).
    Drop {
        /// The player.
        who: String,
        /// Ctrl+Q.
        whole: bool,
    },
    /// One client tick of movement: `move_player_pos` with the on-ground flag and
    /// `client_tick_end`.
    Move {
        /// The player.
        who: String,
        /// Feet position.
        pos: [f64; 3],
        /// The on-ground flag.
        on_ground: bool,
    },
    /// `use_item` with `hand` at a rotation (the server snaps the player to it first): raises a
    /// shield, starts a spear's charge.
    UseItem {
        /// The player.
        who: String,
        /// The hand.
        hand: InteractionHand,
        /// The yaw sent with the packet.
        yaw: f32,
        /// The pitch sent with the packet.
        pitch: f32,
    },
    /// `player_action` release the used item (lowers a shield, ends a spear's charge).
    Release {
        /// The player.
        who: String,
    },
    /// `player_action` STAB (a spear jab).
    Stab {
        /// The player.
        who: String,
    },
    /// `player_action` swap the main hand and the off hand (F): puts a held shield in the off
    /// hand.
    SwapHands {
        /// The player.
        who: String,
    },
    /// A shift click (`container_click` `QUICK_MOVE`) on slot `slot` of the player's inventory
    /// menu: moves armor from the hotbar (slots 36..=44) to its equipment slot.
    QuickMove {
        /// The player.
        who: String,
        /// The inventory menu slot.
        slot: i16,
    },
    /// An RCON command (its answer is recorded).
    Command(String),
    /// Reads every client for this long before the next step.
    Wait(Duration),
    /// Reads every client until the server's game time advanced by this many ticks.
    WaitTicks(u32),
    /// Reads every client until the players' tick counter has moved past what the action's
    /// last [`Act::NextTick`] saw (the first one: past what it reads itself): a server tick has
    /// just ended, so what is sent next reaches the server before the next one. A tick that
    /// ran since the last one counts, so a step between two is sent once a tick.
    NextTick,
    /// Runs `tick rate` with this many ticks a second. Unlike [`Act::Command`], the answer is
    /// no row of the record.
    TickRate(u32),
    /// Reads every client until `data get entity` gives the player's position as `pos`: the
    /// server has handled the moves sent so far, however late they reach it. A wait for ticks
    /// after it counts from there.
    UntilAt {
        /// The player.
        who: String,
        /// Feet position.
        pos: [f64; 3],
    },
    /// Runs `tick step` with this many ticks on the frozen game, then reads every client until
    /// the server's game time advanced by them.
    StepTicks(u32),
    /// Reads every client until `who` saw this many lines starting with `prefix` since the
    /// start of the action; after `SEEN_TIMEOUT` the script fails.
    UntilSeen {
        /// The client that must see them.
        who: String,
        /// The start of the rendered line.
        prefix: String,
        /// How many such lines.
        count: usize,
    },
    /// Reads every client until each of them was told that the player raised its hand (the
    /// "using an item" flag) and then that it lowered it, both since the start of the action;
    /// after `LOWERED_TIMEOUT` the script fails.
    UntilLowered {
        /// The player.
        who: String,
    },
    /// Reads client `who` until it saw entity data `index` of `target` with every bit of
    /// `mask` set (with a time limit): a shield raise before a hit, so the two are one tick
    /// apart on both servers.
    WaitEntityData {
        /// The client that must see it.
        who: String,
        /// The entity.
        target: i32,
        /// The entity data index (8: the living flags).
        index: i32,
        /// The bits that must be set (16: the raised item).
        mask: u8,
        /// How long to wait before failing.
        limit: Duration,
    },
}

/// How long [`Act::NextTick`] waits for the tick counter to move.
const NEXT_TICK_TIMEOUT: Duration = Duration::from_secs(10);

/// How long every client is read between two looks of [`Act::NextTick`] at the counter.
const NEXT_TICK_POLL: Duration = Duration::from_millis(2);

/// How long every client is read before an action begins (see [`CombatScript::act`]).
const LEAD_IN: Duration = Duration::from_millis(15);

/// How long [`Act::UntilLowered`] waits.
const LOWERED_TIMEOUT: Duration = Duration::from_secs(10);

/// How long [`Act::UntilSeen`] waits.
const SEEN_TIMEOUT: Duration = Duration::from_secs(10);

/// The synched data index of the living entity flags, and the flag of a hand in use.
const LIVING_FLAGS: (u8, u8) = (8, 1);

/// Whether `packets` show entity `id` with its hand in use and later without.
fn hand_lowered(packets: &[Captured], id: i32) -> bool {
    let (index, using) = LIVING_FLAGS;
    let mut raised = false;
    let mut lowered = false;
    for packet in packets {
        if packet.state != State::Play || packet.id != cb::SET_ENTITY_DATA {
            continue;
        }
        let Ok(data) = decode_exact::<SetEntityData>(&packet.body) else {
            continue;
        };
        if data.entity_id.0 != id {
            continue;
        }
        for item in &data.items {
            if let EntityDataValue::Byte(flags) = item.value
                && item.index == index
            {
                let in_use = flags & using != 0;
                raised |= in_use;
                lowered = raised && !in_use;
            }
        }
    }
    lowered
}

impl Act {
    /// [`Act::Attack`].
    pub fn attack(who: &str, target: i32) -> Self {
        Self::Attack {
            who: who.to_owned(),
            target,
        }
    }

    /// [`Act::Punch`].
    pub fn punch(who: &str) -> Self {
        Self::Punch {
            who: who.to_owned(),
        }
    }

    /// [`Act::Interact`] with the main hand.
    pub fn interact(who: &str, target: i32, location: [f64; 3], sneak: bool) -> Self {
        Self::Interact {
            who: who.to_owned(),
            target,
            hand: InteractionHand::MainHand,
            location,
            sneak,
        }
    }

    /// [`Act::Hotbar`].
    pub fn hotbar(who: &str, slot: i16) -> Self {
        Self::Hotbar {
            who: who.to_owned(),
            slot,
        }
    }

    /// [`Act::Sprint`].
    pub fn sprint(who: &str, start: bool) -> Self {
        Self::Sprint {
            who: who.to_owned(),
            start,
        }
    }

    /// [`Act::Drop`] of one item.
    pub fn drop_one(who: &str) -> Self {
        Self::Drop {
            who: who.to_owned(),
            whole: false,
        }
    }

    /// [`Act::Move`].
    pub fn move_to(who: &str, pos: [f64; 3], on_ground: bool) -> Self {
        Self::Move {
            who: who.to_owned(),
            pos,
            on_ground,
        }
    }

    /// [`Act::UseItem`].
    pub fn use_item(who: &str, hand: InteractionHand, yaw: f32, pitch: f32) -> Self {
        Self::UseItem {
            who: who.to_owned(),
            hand,
            yaw,
            pitch,
        }
    }

    /// [`Act::Release`].
    pub fn release(who: &str) -> Self {
        Self::Release {
            who: who.to_owned(),
        }
    }

    /// [`Act::Stab`].
    pub fn stab(who: &str) -> Self {
        Self::Stab {
            who: who.to_owned(),
        }
    }

    /// [`Act::SwapHands`].
    pub fn swap_hands(who: &str) -> Self {
        Self::SwapHands {
            who: who.to_owned(),
        }
    }

    /// [`Act::QuickMove`].
    pub fn quick_move(who: &str, slot: i16) -> Self {
        Self::QuickMove {
            who: who.to_owned(),
            slot,
        }
    }

    /// [`Act::Command`].
    pub fn command(command: &str) -> Self {
        Self::Command(command.to_owned())
    }

    /// [`Act::Wait`] of `ms` milliseconds.
    pub fn wait_ms(ms: u64) -> Self {
        Self::Wait(Duration::from_millis(ms))
    }

    /// [`Act::WaitTicks`] of `ticks` server ticks.
    pub fn wait_ticks(ticks: u32) -> Self {
        Self::WaitTicks(ticks)
    }

    /// [`Act::UntilAt`].
    pub fn until_at(who: &str, pos: [f64; 3]) -> Self {
        Self::UntilAt {
            who: who.to_owned(),
            pos,
        }
    }

    /// [`Act::StepTicks`] of `ticks` ticks.
    pub fn step_ticks(ticks: u32) -> Self {
        Self::StepTicks(ticks)
    }

    /// [`Act::UntilSeen`]: `count` lines starting with `prefix`, seen by `who`.
    pub fn until_seen(who: &str, prefix: &str, count: usize) -> Self {
        Self::UntilSeen {
            who: who.to_owned(),
            prefix: prefix.to_owned(),
            count,
        }
    }

    /// [`Act::UntilLowered`].
    pub fn until_lowered(who: &str) -> Self {
        Self::UntilLowered {
            who: who.to_owned(),
        }
    }

    /// [`Act::WaitEntityData`]: bits `mask` at `index` of `target`, seen by `who`, within
    /// `limit_ms`.
    pub fn wait_entity_data(who: &str, target: i32, index: i32, mask: u8, limit_ms: u64) -> Self {
        Self::WaitEntityData {
            who: who.to_owned(),
            target,
            index,
            mask,
            limit: Duration::from_millis(limit_ms),
        }
    }

    /// Whether `self` and `next` are the two halves of one click: an `attack` and a `punch` of
    /// the same player.
    fn swings_with(&self, next: &Self) -> bool {
        matches!(
            (self, next),
            (Self::Attack { who, .. }, Self::Punch { who: other })
                | (Self::Punch { who }, Self::Attack { who: other, .. })
                if who == other
        )
    }

    /// A short description for reports.
    pub fn text(&self, names: &Names) -> String {
        match self {
            Self::Attack { who, target } => format!("{who} attack {}", names.name(*target)),
            Self::Punch { who } => format!("{who} punch"),
            Self::Interact {
                who,
                target,
                hand,
                location,
                sneak,
            } => format!(
                "{who} interact {} {hand:?} at ({}, {}, {}) sneak {sneak}",
                names.name(*target),
                location[0],
                location[1],
                location[2]
            ),
            Self::Hotbar { who, slot } => format!("{who} hotbar {slot}"),
            Self::Sprint { who, start } => {
                format!("{who} {} sprinting", if *start { "start" } else { "stop" })
            }
            Self::Drop { who, whole } => {
                format!("{who} drop {}", if *whole { "stack" } else { "one" })
            }
            Self::Move {
                who,
                pos,
                on_ground,
            } => format!(
                "{who} move ({}, {}, {}) on_ground {on_ground}",
                pos[0], pos[1], pos[2]
            ),
            Self::UseItem {
                who,
                hand,
                yaw,
                pitch,
            } => format!("{who} use_item {hand:?} yaw {yaw} pitch {pitch}"),
            Self::Release { who } => format!("{who} release"),
            Self::Stab { who } => format!("{who} stab"),
            Self::SwapHands { who } => format!("{who} swap hands"),
            Self::QuickMove { who, slot } => format!("{who} quick move slot {slot}"),
            Self::Command(command) => format!("rcon {command}"),
            Self::Wait(duration) => format!("wait {} ms", duration.as_millis()),
            Self::WaitTicks(ticks) => format!("wait {ticks} ticks"),
            Self::NextTick => "wait for the next tick".to_owned(),
            Self::TickRate(rate) => format!("tick rate {rate}"),
            Self::UntilAt { who, pos } => {
                format!(
                    "wait until {who} is at ({}, {}, {})",
                    pos[0], pos[1], pos[2]
                )
            }
            Self::StepTicks(ticks) => format!("step {ticks} ticks"),
            Self::UntilSeen { who, prefix, count } => {
                format!("wait until {who} saw {count} of {prefix:?}")
            }
            Self::UntilLowered { who } => format!("wait until {who} lowered the hand"),
            Self::WaitEntityData {
                who,
                target,
                index,
                mask,
                ..
            } => format!("wait data {index} & {mask:#x} of {target} seen by {who}"),
        }
    }
}

// =============================================================================================
// Records
// =============================================================================================

/// Entity names for rendering: players by name, other entities as `<type>#<id>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names(BTreeMap<i32, String>);

impl Names {
    /// The name of entity `id` (`#<id>` when unknown).
    pub fn name(&self, id: i32) -> String {
        self.0.get(&id).cloned().unwrap_or_else(|| format!("#{id}"))
    }

    /// The id of the last entity named `<type_name>#<id>` (a spawned non-player entity).
    pub fn id_of_type(&self, type_name: &str) -> Option<i32> {
        let prefix = format!("{type_name}#");
        self.0
            .iter()
            .rev()
            .find(|(_, name)| name.starts_with(&prefix))
            .map(|(id, _)| *id)
    }

    /// Names entity `id`.
    pub fn insert(&mut self, id: i32, name: impl Into<String>) {
        self.0.insert(id, name.into());
    }

    /// Learns the entities `packets` spawn (`add_entity`), keeping names already known.
    pub fn learn(&mut self, packets: &[Captured]) {
        for packet in packets {
            if packet.state != State::Play || packet.id != cb::ADD_ENTITY {
                continue;
            }
            if let Ok(add) = decode_exact::<AddEntity>(&packet.body) {
                let id = add.entity_id.0;
                self.0.entry(id).or_insert_with(|| {
                    format!("{}#{id}", entry("minecraft:entity_type", add.entity_type.0))
                });
            }
        }
    }
}

/// What one client received during an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerLog {
    /// The player.
    pub name: String,
    /// Trace index of the first packet of the action (into the player's current session).
    pub from: usize,
    /// Trace index after the last packet of the action.
    pub to: usize,
    /// The rendered packets with their arrival in milliseconds after the action's first step.
    pub lines: Vec<(i64, String)>,
    /// The kick reason, when the player was kicked during the action.
    pub kicked: Option<String>,
}

impl PlayerLog {
    /// The rendered lines without their times.
    pub fn texts(&self) -> Vec<&str> {
        self.lines.iter().map(|(_, l)| l.as_str()).collect()
    }
}

/// One [`CombatScript::act`]: the steps with their send times and every client's packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombatRecord {
    /// The label.
    pub label: String,
    /// The steps as text with their send time in milliseconds after the first.
    pub steps: Vec<(i64, String)>,
    /// What each client received, in join order.
    pub players: Vec<PlayerLog>,
}

impl CombatRecord {
    /// The log of `name`.
    pub fn player(&self, name: &str) -> Option<&PlayerLog> {
        self.players.iter().find(|p| p.name == name)
    }

    /// The rendered lines of `name` (empty when unknown).
    pub fn lines(&self, name: &str) -> Vec<&str> {
        self.player(name).map_or_default(PlayerLog::texts)
    }

    /// The record as report text: the steps, then every client's timed lines.
    pub fn text(&self) -> String {
        let mut out = format!("== {}\n", self.label);
        for (ms, step) in &self.steps {
            let _ = writeln!(out, "  @{ms:>5} > {step}");
        }
        for player in &self.players {
            let _ = writeln!(out, "  [{}]", player.name);
            for (ms, line) in &player.lines {
                let _ = writeln!(out, "    +{ms:>5} {line}");
            }
            if let Some(reason) = &player.kicked {
                let _ = writeln!(out, "    KICKED: {reason}");
            }
        }
        out
    }
}

// =============================================================================================
// Scripts
// =============================================================================================

/// One player of a combat script.
pub struct Fighter {
    /// The name.
    pub name: String,
    /// The connection (`None` after a kick until [`CombatScript::rejoin`]).
    pub session: Option<Session>,
    /// The entity id of the current connection.
    pub entity_id: i32,
}

/// How many ticks the server has run at least when packets that do not stop end a record at
/// [`COMBAT_MAX`] (see [`CombatScript::set_endless`]): half of what a server on time runs.
const ENDLESS_TICKS: i64 = 100;

/// The end of a record: `quiet` server ticks without a new recorded packet.
#[derive(Debug)]
struct QuietWindow {
    quiet: i64,
    /// The tick count at which the last new packets were noticed.
    since: i64,
    seen: usize,
}

impl QuietWindow {
    /// A window of `quiet` ticks opening at tick 0, with `seen` packets already read.
    fn new(quiet: u32, seen: usize) -> Self {
        Self {
            quiet: i64::from(quiet),
            since: 0,
            seen,
        }
    }

    /// Whether the window is over: `seen` packets had been read, and then `ticks` server ticks
    /// had passed since it opened.
    fn observe(&mut self, seen: usize, ticks: i64) -> bool {
        if seen != self.seen {
            self.seen = seen;
            self.since = ticks;
        }
        ticks - self.since >= self.quiet
    }

    /// Whether the server ran `ticks` ticks, enough to say that the packets, and not the
    /// server, kept the window open.
    fn endless(ticks: i64) -> bool {
        ticks >= ENDLESS_TICKS
    }

    /// Why the window is not over `ticks` server ticks after it opened: the server ran too
    /// few (held up, or very slow), or packets kept coming.
    fn unended(&self, ticks: i64) -> String {
        format!(
            "the server ran {ticks} ticks, of which {} followed the last packet; {} quiet \
             ticks end a record",
            ticks - self.since,
            self.quiet
        )
    }
}

/// The score of `name` in an answer of `scoreboard players get` (one of several run together).
fn counter(answer: &str, name: &str) -> Option<i64> {
    let (_, rest) = answer.split_once(&format!("{name} has "))?;
    rest.split_whitespace().next()?.parse().ok()
}

/// The server ticks passed since the clock was started. Each player's play time goes up by one
/// in every server tick, frozen or not.
struct TickClock {
    first: BTreeMap<String, i64>,
    game_time: i64,
    ticks: i64,
    moved: Instant,
}

/// Players on a running server, driven in real time (see the module documentation).
pub struct CombatScript<'a> {
    server: &'a CombatServer,
    rcon: Rcon,
    fighters: Vec<Fighter>,
    names: Names,
    quiet: u32,
    endless: bool,
    queries: i32,
    extra: Vec<i32>,
    /// The tick count the last [`Act::NextTick`] of the running action returned at.
    pacer: Option<TickClock>,
    records: Vec<CombatRecord>,
}

impl<'a> CombatScript<'a> {
    /// Joins every player of the server's setup as an operator, in order, and settles.
    pub async fn start(server: &'a CombatServer) -> Result<Self> {
        let mut rcon = server.connect()?;
        // Before anyone joins, so no operator is told of it. It counts the server's ticks.
        let answer = rcon.command(&format!(
            "scoreboard objectives add {TICK_OBJECTIVE} minecraft.custom:minecraft.play_time"
        ))?;
        if !(answer.contains(TICK_OBJECTIVE) || answer.contains("already exists")) {
            bail!("scoreboard objectives add {TICK_OBJECTIVE} answered {answer:?}");
        }
        let mut script = Self {
            server,
            rcon,
            fighters: Vec::new(),
            names: Names::default(),
            quiet: COMBAT_QUIET_TICKS,
            endless: false,
            queries: 0,
            pacer: None,
            extra: Vec::new(),
            records: Vec::new(),
        };
        let version = server.tick_server().version;
        for name in server.players() {
            let (session, id) = join(server.addr(), name, version).await?;
            script.names.insert(id, name.clone());
            script.fighters.push(Fighter {
                name: name.clone(),
                session: Some(session),
                entity_id: id,
            });
        }
        script.settle().await?;
        Ok(script)
    }

    /// Uses `ticks` instead of [`COMBAT_QUIET_TICKS`] for the next actions.
    pub fn set_quiet(&mut self, ticks: u32) {
        self.quiet = ticks;
    }

    /// While `endless` is set, an action whose packets never stop (a player under water sends
    /// its air supply in every tick) ends at [`COMBAT_MAX`] instead of failing. A server that
    /// did not run half of the ticks of a server on time by then still fails it.
    pub fn set_endless(&mut self, endless: bool) {
        self.endless = endless;
    }

    /// Also records (and waits on) the clientbound play packets `ids` that combat scripts leave
    /// out by default; [`render_packet_with`] decodes `level_event` and `explode`.
    pub fn also_record(&mut self, ids: &[i32]) {
        self.extra.extend_from_slice(ids);
    }

    /// The entity id of player `name`.
    pub fn id(&self, name: &str) -> Result<i32> {
        Ok(self.fighter(name)?.entity_id)
    }

    /// The entity names known so far.
    pub fn names(&self) -> &Names {
        &self.names
    }

    /// The first entity of type `kind` (`armor_stand`, `item`) any client saw spawn after
    /// joining, newest first.
    pub fn find_entity(&self, kind: &str) -> Option<i32> {
        let prefix = format!("{kind}#");
        self.names
            .0
            .iter()
            .rev()
            .find(|(_, n)| n.starts_with(&prefix))
            .map(|(id, _)| *id)
    }

    /// The connection of player `name`.
    pub fn session(&mut self, name: &str) -> Result<&mut Session> {
        self.fighter_mut(name)?
            .session
            .as_mut()
            .with_context(|| format!("{name} is not connected"))
    }

    /// Every record so far.
    pub fn records(&self) -> &[CombatRecord] {
        &self.records
    }

    /// Runs an RCON command without recording it.
    pub fn command(&mut self, command: &str) -> Result<String> {
        self.rcon.command(command)
    }

    /// Teleports `name` to `pos` facing `yaw`/`pitch` with RCON `tp`, waits until the client
    /// confirmed it, sends one on-ground move at `pos` and settles.
    pub async fn place(&mut self, name: &str, pos: [f64; 3], yaw: f32, pitch: f32) -> Result<()> {
        let mark = self.session(name)?.mark();
        let command = format!("tp {name} {} {} {} {yaw} {pitch}", pos[0], pos[1], pos[2]);
        self.rcon.command(&command)?;
        let teleport = cb::PLAYER_POSITION;
        let session = self.session(name)?;
        let arrived = session
            .pump_until(PLACE_TIMEOUT, &mut |t| {
                t.play_since(mark, teleport).next().is_some()
            })
            .await?;
        if !arrived {
            bail!("{name} received no teleport for `{command}`");
        }
        // The confirmation leaves 100 ms after the teleport (see `TestClient::play`).
        session.pump_for(Duration::from_millis(250)).await?;
        session.move_tick(pos[0], pos[1], pos[2]).await?;
        self.settle().await
    }

    /// Runs `steps` in order, then reads every client until the server has handled what they
    /// sent and no combat packet arrived for the quiet ticks, and records it all as `label`.
    /// An `attack` and a `punch` of one player that follow each other leave in one write. That
    /// makes a server tick between them rare, but does not exclude it: the server's network
    /// thread queues each packet on its own for the server thread, which handles what is queued
    /// at the start of a tick and, on Paper, also one by one while it waits for the next tick
    /// (an arrival wakes it). A tick falls between the two when the queue runs empty at a
    /// tick's start between their arrivals.
    ///
    /// Before anything is sent every client is read for 15 ms. The action before ended on
    /// an answer that a server with long ticks gives as it empties its queue at a tick's start;
    /// this moves the first packets away from that moment.
    pub async fn act(&mut self, label: &str, steps: &[Act]) -> Result<CombatRecord> {
        // A player whose connection ends here is read as ended below.
        let mut kicks = self.read_all(LEAD_IN).await;
        let marks: Vec<Option<usize>> = self
            .fighters
            .iter()
            .map(|f| f.session.as_ref().map(Session::mark))
            .collect();
        let start = Instant::now();
        let mut texts = Vec::new();
        self.pacer = None;
        let mut sent_with_the_last = false;
        for (index, step) in steps.iter().enumerate() {
            let at = millis(start, Instant::now());
            let mut text = step.text(&self.names);
            match step {
                // Already on its way.
                _ if sent_with_the_last => sent_with_the_last = false,
                Act::Wait(duration) => {
                    kicks.extend(self.read_all(*duration).await);
                }
                Act::WaitTicks(ticks) => {
                    kicks.extend(self.wait_server_ticks(*ticks).await?);
                }
                Act::NextTick => {
                    let waited = self.wait_next_tick().await;
                    let (ticks, ended) =
                        waited.with_context(|| format!("in the action {label:?}"))?;
                    let _ = write!(text, " -> {ticks}");
                    kicks.extend(ended);
                }
                Act::TickRate(rate) => {
                    let answer = self.rcon.command(&format!("tick rate {rate}"))?;
                    if !answer.contains("tick rate") {
                        bail!("in the action {label:?}: `tick rate {rate}` answered {answer:?}");
                    }
                }
                Act::UntilAt { who, pos } => {
                    kicks.extend(self.wait_position(who, *pos).await?);
                }
                Act::StepTicks(ticks) => {
                    kicks.extend(self.step_ticks(*ticks).await?);
                }
                Act::UntilSeen { who, prefix, count } => {
                    let waited = self.wait_seen(who, prefix, *count, &marks).await;
                    kicks.extend(waited.with_context(|| format!("in the action {label:?}"))?);
                }
                Act::UntilLowered { who } => {
                    let waited = self.wait_lowered(who, &marks).await;
                    kicks.extend(waited.with_context(|| format!("in the action {label:?}"))?);
                }
                Act::WaitEntityData {
                    who,
                    target,
                    index,
                    mask,
                    limit,
                } => {
                    self.wait_entity_data(who, *target, *index, *mask, *limit)
                        .await?;
                }
                Act::Command(command) => {
                    let answer = self.rcon.command(command)?;
                    let _ = write!(text, " -> {}", answer.trim());
                }
                other => {
                    let next = steps.get(index + 1);
                    sent_with_the_last = next.is_some_and(|next| other.swings_with(next));
                    let sent = match next {
                        Some(next) if sent_with_the_last => self.send_swing(other, next).await,
                        _ => self.send_step(other).await,
                    };
                    if let Err(e) = sent {
                        let _ = write!(text, " (send failed: {e:#})");
                    }
                }
            }
            texts.push((at, text));
        }
        self.quiet_end(label, &mut kicks).await?;
        let mut record = self.collect(label, start, &marks, texts, &kicks);
        if steps.iter().any(|step| matches!(step, Act::TickRate(_))) {
            without_rate_notice(&mut record);
        }
        for name in kicks.keys() {
            if let Ok(fighter) = self.fighter_mut(name) {
                fighter.session = None;
            }
        }
        self.records.push(record.clone());
        Ok(record)
    }

    /// Joins `name` again after a kick (or a disconnect) and settles.
    pub async fn rejoin(&mut self, name: &str) -> Result<()> {
        let addr = self.server.addr();
        let version = self.server.tick_server().version;
        let (session, id) = join(addr, name, version).await?;
        self.names.insert(id, name.to_owned());
        let fighter = self.fighter_mut(name)?;
        fighter.session = Some(session);
        fighter.entity_id = id;
        self.settle().await
    }

    /// Reads every client until the server has handled what they sent and the quiet ticks
    /// passed.
    pub async fn settle(&mut self) -> Result<()> {
        let mut kicks = BTreeMap::new();
        self.quiet_end("settling", &mut kicks).await?;
        if let Some((name, reason)) = kicks.into_iter().next() {
            bail!("{name} lost its connection while settling: {reason}");
        }
        Ok(())
    }

    /// Lets `duration` pass while reading every client, then settles.
    pub async fn wait(&mut self, duration: Duration) -> Result<()> {
        let kicks = self.read_all(duration).await;
        if let Some((name, reason)) = kicks.into_iter().next() {
            bail!("{name} lost its connection while waiting: {reason}");
        }
        self.settle().await
    }

    /// Reads client `who` until a `set_entity_data` of `target` carries `index` with every
    /// bit of `mask` set, or errors once `limit` passed: proves the server handled the raise
    /// before the next step is sent, so the raise and the hit are one tick apart on both
    /// servers without a fixed sleep.
    async fn wait_entity_data(
        &mut self,
        who: &str,
        target: i32,
        index: i32,
        mask: u8,
        limit: Duration,
    ) -> Result<()> {
        let start = Instant::now();
        let session = self.session(who)?;
        // Only what arrives from now on: an earlier raise must not satisfy this one.
        let mark = session.mark();
        loop {
            let seen = session.trace().packets[mark..].iter().any(|packet| {
                decoded::<SetEntityData>(&packet.body).is_ok_and(|data| {
                    data.entity_id.0 == target
                        && data.items.iter().any(|item| {
                            i32::from(item.index) == index
                                && matches!(item.value, EntityDataValue::Byte(byte) if byte & mask == mask)
                        })
                })
            });
            if seen {
                return Ok(());
            }
            if start.elapsed() > limit {
                let mut seen_items = Vec::new();
                for packet in &session.trace().packets[mark..] {
                    if packet.name().contains("entity_data")
                        && let Ok(data) = decoded::<SetEntityData>(&packet.body)
                        && data.entity_id.0 == target
                    {
                        for item in data.items {
                            seen_items.push(format!("{}={:?}", item.index, item.value));
                        }
                    }
                }
                bail!(
                    "{who} did not see entity data {index} with mask {mask:#x} of entity {target} within {limit:?} (saw {seen_items:?})"
                );
            }
            session.pump_for(Duration::from_millis(5)).await?;
        }
    }

    /// Waits until the server's game time advanced by `ticks` ticks while reading every
    /// client, then settles: wall-clock sleeps run short when the server ticks slowly.
    pub async fn wait_ticks(&mut self, ticks: u32) -> Result<()> {
        let kicks = self.wait_server_ticks(ticks).await?;
        if let Some((name, reason)) = kicks.into_iter().next() {
            bail!("{name} lost its connection while waiting: {reason}");
        }
        self.settle().await
    }

    /// The server's game time (`time query gametime`), the last number of the answer.
    fn game_time(&mut self) -> Result<i64> {
        let answer = self.rcon.command("time query gametime")?;
        answer
            .split(|c: char| !c.is_ascii_digit() && c != '-')
            .rfind(|t| !t.is_empty())
            .and_then(|t| t.parse().ok())
            .with_context(|| format!("time query gametime answered {answer:?}"))
    }

    /// Reads every client until the server advanced `ticks` ticks, returning any kicks.
    async fn wait_server_ticks(&mut self, ticks: u32) -> Result<BTreeMap<String, String>> {
        let start = self.game_time()?;
        self.wait_game_time(start, ticks).await
    }

    /// [`Act::StepTicks`]: the game time is read before the step, while it stands still.
    async fn step_ticks(&mut self, ticks: u32) -> Result<BTreeMap<String, String>> {
        let start = self.game_time()?;
        self.rcon.command(&format!("tick step {ticks}"))?;
        self.wait_game_time(start, ticks).await
    }

    /// Reads every client until the game time reached `start + ticks`, returning any kicks.
    async fn wait_game_time(&mut self, start: i64, ticks: u32) -> Result<BTreeMap<String, String>> {
        let deadline = Instant::now()
            + Duration::from_secs(u64::from(ticks).saturating_mul(2).saturating_add(30));
        loop {
            let kicks = self.read_all(Duration::from_millis(50)).await;
            if !kicks.is_empty() {
                return Ok(kicks);
            }
            if self.game_time()? >= start + i64::from(ticks) {
                return Ok(BTreeMap::new());
            }
            if Instant::now() >= deadline {
                bail!("the server did not advance {ticks} ticks within {deadline:?}");
            }
        }
    }

    /// [`Act::NextTick`]: returns the ticks passed since the action's first one.
    async fn wait_next_tick(&mut self) -> Result<(i64, BTreeMap<String, String>)> {
        let deadline = Instant::now() + NEXT_TICK_TIMEOUT;
        let mut clock = if let Some(mut clock) = self.pacer.take() {
            clock.moved = Instant::now();
            clock
        } else {
            let mut clock = TickClock {
                first: BTreeMap::new(),
                game_time: self.game_time()?,
                ticks: 0,
                moved: Instant::now(),
            };
            self.server_ticks(&mut clock)?;
            clock
        };
        let from = clock.ticks;
        while self.server_ticks(&mut clock)? <= from {
            let kicks = self.read_all(NEXT_TICK_POLL).await;
            if !kicks.is_empty() {
                return Ok((clock.ticks, kicks));
            }
            if Instant::now() >= deadline {
                bail!("no server tick ended within {NEXT_TICK_TIMEOUT:?}");
            }
        }
        let ticks = clock.ticks;
        self.pacer = Some(clock);
        Ok((ticks, BTreeMap::new()))
    }

    /// [`Act::UntilAt`].
    async fn wait_position(
        &mut self,
        who: &str,
        pos: [f64; 3],
    ) -> Result<BTreeMap<String, String>> {
        let deadline = Instant::now() + PLACE_TIMEOUT;
        let expected = format!("[{:?}d, {:?}d, {:?}d]", pos[0], pos[1], pos[2]);
        loop {
            let answer = self.rcon.command(&format!("data get entity {who} Pos"))?;
            if answer.trim_end().ends_with(&expected) {
                return Ok(BTreeMap::new());
            }
            let kicks = self.read_all(Duration::from_millis(50)).await;
            if !kicks.is_empty() {
                return Ok(kicks);
            }
            if Instant::now() >= deadline {
                bail!("{who} is not at {expected} within {PLACE_TIMEOUT:?}: {answer}");
            }
        }
    }

    /// [`Act::UntilSeen`]: the packets of the action start at `marks`.
    async fn wait_seen(
        &mut self,
        who: &str,
        prefix: &str,
        count: usize,
        marks: &[Option<usize>],
    ) -> Result<BTreeMap<String, String>> {
        let index = self
            .fighters
            .iter()
            .position(|f| f.name == who)
            .with_context(|| format!("no player {who}"))?;
        let deadline = Instant::now() + SEEN_TIMEOUT;
        loop {
            let (Some(session), Some(from)) = (&self.fighters[index].session, marks[index]) else {
                bail!("{who} is not connected");
            };
            let seen = session.trace().packets[from..]
                .iter()
                .filter_map(|p| render_packet_with(p, &self.names, &self.extra))
                .filter(|line| line.starts_with(prefix))
                .count();
            if seen >= count {
                return Ok(BTreeMap::new());
            }
            if Instant::now() >= deadline {
                bail!("{who} saw {seen} of {count} lines {prefix:?} within {SEEN_TIMEOUT:?}");
            }
            let kicks = self.read_all(END_POLL).await;
            if !kicks.is_empty() {
                return Ok(kicks);
            }
        }
    }

    /// [`Act::UntilLowered`]: the packets of the action start at `marks`.
    async fn wait_lowered(
        &mut self,
        who: &str,
        marks: &[Option<usize>],
    ) -> Result<BTreeMap<String, String>> {
        let id = self.id(who)?;
        let deadline = Instant::now() + LOWERED_TIMEOUT;
        loop {
            let waiting: Vec<&str> = self
                .fighters
                .iter()
                .zip(marks)
                .filter(|(fighter, mark)| {
                    let (Some(session), Some(from)) = (&fighter.session, **mark) else {
                        return false;
                    };
                    let packets = session.trace().packets.get(from..).unwrap_or_default();
                    !hand_lowered(packets, id)
                })
                .map(|(fighter, _)| fighter.name.as_str())
                .collect();
            if waiting.is_empty() {
                return Ok(BTreeMap::new());
            }
            if Instant::now() >= deadline {
                bail!(
                    "{who} never raised and then lowered the hand within {LOWERED_TIMEOUT:?}, \
                     as seen by {}",
                    waiting.join(", ")
                );
            }
            let kicks = self.read_all(Duration::from_millis(50)).await;
            if !kicks.is_empty() {
                return Ok(kicks);
            }
        }
    }

    /// Disconnects everyone and returns the records.
    pub async fn finish(mut self) -> Result<Vec<CombatRecord>> {
        for fighter in &mut self.fighters {
            if let Some(session) = fighter.session.take() {
                drop(session.disconnect().await);
            }
        }
        Ok(self.records)
    }

    fn fighter(&self, name: &str) -> Result<&Fighter> {
        self.fighters
            .iter()
            .find(|f| f.name == name)
            .with_context(|| format!("no player {name}"))
    }

    fn fighter_mut(&mut self, name: &str) -> Result<&mut Fighter> {
        self.fighters
            .iter_mut()
            .find(|f| f.name == name)
            .with_context(|| format!("no player {name}"))
    }

    /// Sends the packets of one step (not a wait or a command).
    #[allow(clippy::too_many_lines, reason = "one arm per step")]
    async fn send_step(&mut self, step: &Act) -> Result<()> {
        match step {
            Act::Attack { who, target } => {
                self.session(who)?
                    .send(&Attack {
                        entity_id: VarInt(*target),
                    })
                    .await
            }
            Act::Punch { who } => self.session(who)?.send(&Punch).await,
            Act::Interact {
                who,
                target,
                hand,
                location,
                sneak,
            } => {
                self.session(who)?
                    .send(&Interact {
                        entity_id: VarInt(*target),
                        hand: *hand,
                        location: LpVec3(Vec3::new(location[0], location[1], location[2])),
                        using_secondary_action: *sneak,
                    })
                    .await
            }
            Act::Hotbar { who, slot } => self.session(who)?.set_carried_item(*slot).await,
            Act::Sprint { who, start } => {
                let id = self.id(who)?;
                let action = if *start {
                    player_command_action::START_SPRINTING
                } else {
                    player_command_action::STOP_SPRINTING
                };
                self.session(who)?
                    .send(&PlayerCommand {
                        entity_id: VarInt(id),
                        action: VarInt(action),
                        data: VarInt(0),
                    })
                    .await
            }
            Act::Drop { who, whole } => self.session(who)?.drop_item(*whole).await,
            Act::UseItem {
                who,
                hand,
                yaw,
                pitch,
            } => {
                let session = self.session(who)?;
                session.sequence += 1;
                let sequence = session.sequence;
                session
                    .send(&UseItem {
                        hand: *hand,
                        sequence: VarInt(sequence),
                        yaw: *yaw,
                        pitch: *pitch,
                    })
                    .await
            }
            Act::Release { who } => {
                self.session(who)?
                    .send(&player_action(PlayerActionKind::ReleaseUseItem))
                    .await
            }
            Act::Stab { who } => {
                self.session(who)?
                    .send(&player_action(PlayerActionKind::Stab))
                    .await
            }
            Act::SwapHands { who } => self.session(who)?.swap_hands().await,
            Act::QuickMove { who, slot } => {
                self.session(who)?
                    .click(&Click::pickup(0, *slot, 0).input(ClickType::QuickMove))
                    .await
            }
            Act::Move {
                who,
                pos,
                on_ground,
            } => {
                let session = self.session(who)?;
                session
                    .send(&play::MovePlayerPos {
                        x: pos[0],
                        y: pos[1],
                        z: pos[2],
                        flags: if *on_ground { move_flags::ON_GROUND } else { 0 },
                    })
                    .await?;
                session.send(&ClientTickEnd).await
            }
            Act::Command(_)
            | Act::Wait(_)
            | Act::WaitTicks(_)
            | Act::NextTick
            | Act::TickRate(_)
            | Act::StepTicks(_)
            | Act::UntilSeen { .. }
            | Act::UntilAt { .. }
            | Act::UntilLowered { .. }
            | Act::WaitEntityData { .. } => Ok(()),
        }
    }

    /// Reads every connected client at the same time for `duration`. Returns the players whose
    /// connection ended, with the reason.
    async fn read_all(&mut self, duration: Duration) -> BTreeMap<String, String> {
        self.read_except(duration, &BTreeMap::new()).await
    }

    /// [`Self::read_all`] without the players in `gone`, whose connection has ended already.
    async fn read_except(
        &mut self,
        duration: Duration,
        gone: &BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        let reads = self.fighters.iter_mut().filter_map(|fighter| {
            if gone.contains_key(&fighter.name) {
                return None;
            }
            let session = fighter.session.as_mut()?;
            let name = fighter.name.clone();
            Some(async move { (name, session.pump_for(duration).await) })
        });
        let mut ended = BTreeMap::new();
        for (name, read) in join_all(reads).await {
            if let Err(e) = read {
                ended.insert(name, ended_by(&e));
            }
        }
        ended
    }

    /// Waits until the server has handled everything every client sent, so that what it sent
    /// while doing so has been read; players whose connection ends go to `gone`. Fails when a
    /// connected client gets no answer within [`COMBAT_MAX`].
    async fn handled(&mut self, gone: &mut BTreeMap<String, String>) -> Result<()> {
        self.queries += 1;
        let id = OWN_QUERY_IDS + self.queries;
        let asks = self.fighters.iter_mut().filter_map(|fighter| {
            if gone.contains_key(&fighter.name) {
                return None;
            }
            let session = fighter.session.as_mut()?;
            let name = fighter.name.clone();
            Some(async move { (name, session_handled(session, id, COMBAT_MAX).await) })
        });
        for (name, answered) in join_all(asks).await {
            match answered {
                Ok(true) => {}
                Ok(false) => bail!("the server did not answer {name} within {COMBAT_MAX:?}"),
                Err(e) => {
                    gone.insert(name, ended_by(&e));
                }
            }
        }
        Ok(())
    }

    /// The end of an action: the server has handled what was sent, and then the quiet ticks
    /// passed without a recorded packet. No record is cut short silently: when that has not
    /// happened after [`COMBAT_MAX`], because the server did not run the ticks or packets did
    /// not stop, this fails. The one exception is a script that said its packets do not stop
    /// ([`CombatScript::set_endless`]) on a server that did run.
    async fn quiet_end(&mut self, label: &str, gone: &mut BTreeMap<String, String>) -> Result<()> {
        let marks: Vec<usize> = self
            .fighters
            .iter()
            .map(|f| f.session.as_ref().map_or(0, Session::mark))
            .collect();
        self.handled(gone).await?;
        let deadline = Instant::now() + COMBAT_MAX;
        let mut clock = TickClock {
            first: BTreeMap::new(),
            game_time: self.game_time()?,
            ticks: 0,
            moved: Instant::now(),
        };
        self.server_ticks(&mut clock)?;
        let mut window = QuietWindow::new(self.quiet, self.recorded_since(&marks));
        loop {
            for (name, reason) in self.read_except(END_POLL, gone).await {
                gone.entry(name).or_insert(reason);
            }
            // Counted before the ticks are asked for: the tick is never earlier than a packet.
            let seen = self.recorded_since(&marks);
            let ticks = self.server_ticks(&mut clock)?;
            if window.observe(seen, ticks) {
                // RCON is another connection: its tick count does not prove that the packets
                // of those ticks have been read.
                self.handled(gone).await?;
                if self.recorded_since(&marks) == seen {
                    return Ok(());
                }
            }
            if Instant::now() >= deadline {
                if self.endless && QuietWindow::endless(ticks) {
                    return Ok(());
                }
                bail!(
                    "{label}: no end within {COMBAT_MAX:?}: {}; the last packets: {}",
                    window.unended(ticks),
                    self.last_recorded(&marks).join(" | ")
                );
            }
        }
    }

    /// How many packets that are recorded arrived since `marks`.
    fn recorded_since(&self, marks: &[usize]) -> usize {
        self.fighters
            .iter()
            .zip(marks)
            .filter_map(|(fighter, &from)| fighter.session.as_ref().map(|s| (s, from)))
            .map(|(session, from)| {
                session
                    .trace()
                    .packets
                    .iter()
                    .skip(from)
                    .filter(|p| {
                        p.state == State::Play
                            && (is_combat_packet(p.id) || self.extra.contains(&p.id))
                    })
                    .count()
            })
            .sum()
    }

    /// The last lines recorded since `marks`, a few per player, to say what kept a record open.
    fn last_recorded(&self, marks: &[usize]) -> Vec<String> {
        self.fighters
            .iter()
            .zip(marks)
            .filter_map(|(fighter, &from)| fighter.session.as_ref().map(|s| (fighter, s, from)))
            .flat_map(|(fighter, session, from)| {
                let packets = session.trace().packets.get(from..).unwrap_or_default();
                packets
                    .iter()
                    .rev()
                    .filter_map(|p| render_packet_with(p, &self.names, &self.extra))
                    .take(3)
                    .map(move |line| format!("{}: {line}", fighter.name))
            })
            .collect()
    }

    /// The server ticks since `clock` was started: the most any player's counter moved. When
    /// no counter moves (no player has a tick of its own), the game time counts instead.
    fn server_ticks(&mut self, clock: &mut TickClock) -> Result<i64> {
        let answer = self.rcon.command(&format!(
            "execute as @a run scoreboard players get @s {TICK_OBJECTIVE}"
        ))?;
        let mut ticks = clock.ticks;
        for fighter in &self.fighters {
            if let Some(now) = counter(&answer, &fighter.name) {
                let first = *clock.first.entry(fighter.name.clone()).or_insert(now);
                ticks = ticks.max(now - first);
            }
        }
        if ticks > clock.ticks {
            clock.moved = Instant::now();
        } else if clock.moved.elapsed() >= COUNTER_STANDSTILL {
            ticks = ticks.max(self.game_time()? - clock.game_time);
        }
        clock.ticks = ticks;
        Ok(ticks)
    }

    /// Sends an `attack` and a `punch` of one player in one write (see [`Act::swings_with`]).
    async fn send_swing(&mut self, first: &Act, second: &Act) -> Result<()> {
        match (first, second) {
            (Act::Attack { who, target }, Act::Punch { .. }) => {
                let attack = Attack {
                    entity_id: VarInt(*target),
                };
                self.session(who)?.send_two(&attack, &Punch).await
            }
            (Act::Punch { who }, Act::Attack { target, .. }) => {
                let attack = Attack {
                    entity_id: VarInt(*target),
                };
                self.session(who)?.send_two(&Punch, &attack).await
            }
            _ => bail!("not an attack and a punch"),
        }
    }

    /// Builds the record of an action from the trace marks taken before it.
    fn collect(
        &mut self,
        label: &str,
        start: Instant,
        marks: &[Option<usize>],
        steps: Vec<(i64, String)>,
        kicks: &BTreeMap<String, String>,
    ) -> CombatRecord {
        for (fighter, mark) in self.fighters.iter().zip(marks) {
            if let (Some(session), Some(from)) = (&fighter.session, *mark) {
                let packets = session.trace().packets.get(from..).unwrap_or_default();
                self.names.learn(packets);
            }
        }
        let mut players = Vec::new();
        for (fighter, mark) in self.fighters.iter().zip(marks) {
            let (Some(session), Some(from)) = (&fighter.session, *mark) else {
                continue;
            };
            let to = session.mark();
            let mut lines = Vec::new();
            for index in from..to {
                let packet = &session.trace().packets[index];
                if let Some(line) = render_packet_with(packet, &self.names, &self.extra) {
                    let ms = session
                        .arrival(index)
                        .map_or(-1, |arrival| millis(start, arrival));
                    lines.push((ms, line));
                }
            }
            players.push(PlayerLog {
                name: fighter.name.clone(),
                from,
                to,
                lines,
                kicked: kicks.get(&fighter.name).cloned(),
            });
        }
        CombatRecord {
            label: label.to_owned(),
            steps,
            players,
        }
    }
}

/// Drops the notice the operators get of each `tick rate` an action runs to pace itself.
fn without_rate_notice(record: &mut CombatRecord) {
    for log in &mut record.players {
        log.lines
            .retain(|(_, line)| !line.contains("commands.tick.rate.success"));
    }
}

/// Why reading a connection failed: the kick's reason when the server gave one.
fn ended_by(error: &anyhow::Error) -> String {
    error
        .chain()
        .find_map(|c| c.downcast_ref::<Kicked>().map(ToString::to_string))
        .unwrap_or_else(|| format!("{error:#}"))
}

/// A `player_action` without a block (release, stab): origin, face down, sequence 0, as the
/// client sends them.
fn player_action(action: PlayerActionKind) -> PlayerAction {
    PlayerAction {
        action,
        pos: BlockPos::new(0, 0, 0),
        face: 0,
        sequence: VarInt(0),
    }
}

/// Joins `name` as an operator and waits until it may act; returns the session and its entity
/// id.
async fn join(
    addr: SocketAddr,
    name: &str,
    version: plank_data::GameVersion,
) -> Result<(Session, i32)> {
    let login = LoginOptions::for_version(addr, version);
    // A fresh reference runtime can still throttle the first connections.
    let mut last = None;
    let mut session = None;
    for attempt in 0..3 {
        match Session::join_op_login(addr, name, OPERATOR_LEVEL, &login).await {
            Ok(joined) => {
                session = Some(joined);
                break;
            }
            Err(error) if attempt < 2 && error.to_string().contains("Connection throttled") => {
                last = Some(error);
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(error) => return Err(error),
        }
    }
    let Some(session) = session else {
        return Err(last.unwrap_or_else(|| anyhow::anyhow!("{name} could not join")));
    };
    let id = session
        .trace()
        .own_entity_id()
        .with_context(|| format!("{name} has no entity id"))?;
    Ok((session, id))
}

/// Milliseconds from `start` to `at` (negative before it).
fn millis(start: Instant, at: Instant) -> i64 {
    match at.checked_duration_since(start) {
        Some(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
        None => -i64::try_from((start - at).as_millis()).unwrap_or(i64::MAX),
    }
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

// =============================================================================================
// Rendering
// =============================================================================================

/// Whether [`render_packet`] renders packet `id` (and so whether it keeps an action going).
pub fn is_combat_packet(id: i32) -> bool {
    matches!(
        id,
        cb::DAMAGE_EVENT
            | cb::HURT_ANIMATION
            | cb::SET_HEALTH
            | cb::ENTITY_EVENT
            | cb::SET_ENTITY_MOTION
            | ADD_ENTITY_MOTION
            | cb::SOUND
            | cb::SOUND_ENTITY
            | cb::ANIMATE
            | cb::SWING_ANIMATION
            | cb::LEVEL_PARTICLES
            | cb::UPDATE_ATTRIBUTES
            | cb::SET_ENTITY_DATA
            | cb::SET_EQUIPMENT
            | cb::CONTAINER_SET_SLOT
            | cb::SET_PLAYER_INVENTORY
            | cb::UPDATE_MOB_EFFECT
            | cb::REMOVE_MOB_EFFECT
            | cb::PLAYER_POSITION
            | cb::SYSTEM_CHAT
            | cb::DISCONNECT
            | cb::ADD_ENTITY
            | cb::REMOVE_ENTITIES
            | cb::PLAYER_COMBAT_KILL
            | cb::PLAYER_COMBAT_ENTER
            | cb::PLAYER_COMBAT_END
            | cb::COOLDOWN
            | cb::SET_EXPERIENCE
    )
}

/// One clientbound play packet as a line, or `None` for packets combat scripts leave out
/// (movement, chunks, time, keep-alives, light). A body the codec cannot decode is shown as
/// `<name> <undecodable: ...> <hex>`.
pub fn render_packet(packet: &Captured, names: &Names) -> Option<String> {
    render_packet_with(packet, names, &[])
}

/// [`render_packet`] that also renders the packets `extra` (see [`CombatScript::also_record`]):
/// `level_event` and `explode` are decoded, others shown by name and size.
#[allow(clippy::too_many_lines, reason = "one arm per packet")]
pub fn render_packet_with(packet: &Captured, names: &Names, extra: &[i32]) -> Option<String> {
    if packet.state != State::Play || !(is_combat_packet(packet.id) || extra.contains(&packet.id)) {
        return None;
    }
    let body = packet.body.as_slice();
    let n = |id: i32| names.name(id);
    let text = match packet.id {
        cb::DAMAGE_EVENT => decoded::<DamageEvent>(body).map(|d| {
            let position = d
                .source_position
                .map_or_default(|p| format!(" at ({}, {}, {})", p.x, p.y, p.z));
            format!(
                "damage_event {} type {} cause {} direct {}{position}",
                n(d.entity_id.0),
                entry("minecraft:damage_type", d.source_type.0),
                d.source_cause_id.0.map_or_else(|| "-".to_owned(), n),
                d.source_direct_id.0.map_or_else(|| "-".to_owned(), n),
            )
        }),
        cb::HURT_ANIMATION => decoded::<HurtAnimation>(body)
            .map(|h| format!("hurt_animation {} yaw {}", n(h.entity_id.0), h.yaw)),
        cb::SET_HEALTH => decoded::<SetHealth>(body).map(|h| {
            format!(
                "set_health {} food {} saturation {}",
                h.health, h.food.0, h.saturation
            )
        }),
        cb::ENTITY_EVENT => decoded::<EntityEvent>(body)
            .map(|e| format!("entity_event {} {}", n(e.entity_id), e.event)),
        cb::SET_ENTITY_MOTION => decoded::<SetEntityMotion>(body).map(|m| {
            let v = m.velocity.0;
            format!("motion {} ({}, {}, {})", n(m.entity_id.0), v.x, v.y, v.z)
        }),
        ADD_ENTITY_MOTION => decoded::<AddEntityMotion>(body).map(|m| {
            let v = m.impulse.0;
            let who = n(m.entity_id.0);
            format!("add_entity_motion {who} ({}, {}, {})", v.x, v.y, v.z)
        }),
        cb::SOUND => decoded::<Sound>(body).map(|s| {
            format!(
                "sound {} {} at ({}, {}, {}) volume {} pitch {:.3}",
                sound_name(&s.sound),
                source_name(s.source.0),
                f64::from(s.x) / 8.0,
                f64::from(s.y) / 8.0,
                f64::from(s.z) / 8.0,
                s.volume,
                s.pitch
            )
        }),
        cb::SOUND_ENTITY => decoded::<SoundEntity>(body).map(|s| {
            format!(
                "sound_entity {} {} on {} volume {} pitch {:.3}",
                sound_name(&s.sound),
                source_name(s.source.0),
                n(s.entity_id.0),
                s.volume,
                s.pitch
            )
        }),
        cb::ANIMATE => decoded::<Animate>(body)
            .map(|a| format!("animate {} action {}", n(a.entity_id.0), a.action)),
        cb::SWING_ANIMATION => decoded::<SwingAnimation>(body).map(|s| {
            format!(
                "swing {} hand {} type {} duration {}",
                n(s.entity_id.0),
                s.hand.0,
                s.kind.0,
                s.duration.0
            )
        }),
        cb::LEVEL_PARTICLES => decoded::<LevelParticles>(body).map(|p| {
            let particle = match &p.particle {
                ParticleOptions::Simple(id) => entry("minecraft:particle_type", *id),
                other => format!("{other:?}"),
            };
            format!(
                "particles {particle} at ({:.4}, {:.4}, {:.4}) dist ({}, {}, {}) speed ({}, {}, {}) count {}",
                p.x,
                p.y,
                p.z,
                p.x_dist,
                p.y_dist,
                p.z_dist,
                p.x_max_speed,
                p.y_max_speed,
                p.z_max_speed,
                p.count.0
            )
        }),
        cb::UPDATE_ATTRIBUTES => decoded::<UpdateAttributes>(body).map(|u| {
            let attributes: Vec<String> = u
                .attributes
                .iter()
                .map(|a| {
                    let modifiers: Vec<String> = a
                        .modifiers
                        .iter()
                        .map(|m| format!("{} {} op {}", m.id, m.amount, m.operation.0))
                        .collect();
                    format!(
                        "{} base {} [{}]",
                        entry("minecraft:attribute", a.attribute.0),
                        a.base,
                        modifiers.join(", ")
                    )
                })
                .collect();
            format!("attributes {} {}", n(u.entity_id.0), attributes.join("; "))
        }),
        cb::SET_ENTITY_DATA => decoded::<SetEntityData>(body).map(|d| {
            let items: Vec<String> = d
                .items
                .iter()
                .map(|i| format!("{}={:?}", i.index, i.value))
                .collect();
            format!("data {} {}", n(d.entity_id.0), items.join(" "))
        }),
        cb::SET_EQUIPMENT => {
            stacks::install();
            stacks::decode_set_equipment(body)
                .map(|e| {
                    let entries: Vec<String> = e
                        .entries
                        .iter()
                        .map(|s| format!("{}={}", s.slot, encoded_text(&s.stack)))
                        .collect();
                    format!("equipment {} {}", n(e.entity_id.0), entries.join(" "))
                })
                .map_err(|e| format!("<undecodable: {e}>"))
        }
        cb::CONTAINER_SET_SLOT => {
            stacks::install();
            stacks::decode_container_set_slot(body)
                .map(|s: ContainerSetSlot| {
                    format!(
                        "container_slot {} slot {} {}",
                        s.container_id.0,
                        s.slot,
                        encoded_text(&s.stack)
                    )
                })
                .map_err(|e| format!("<undecodable: {e}>"))
        }
        cb::SET_PLAYER_INVENTORY => {
            stacks::install();
            stacks::decode_set_player_inventory(body)
                .map(|s: SetPlayerInventory| {
                    format!("inventory slot {} {}", s.slot.0, encoded_text(&s.stack))
                })
                .map_err(|e| format!("<undecodable: {e}>"))
        }
        cb::UPDATE_MOB_EFFECT => decoded::<UpdateMobEffect>(body).map(|e| {
            format!(
                "effect {} {} amplifier {} duration {} flags {}",
                n(e.entity_id.0),
                entry("minecraft:mob_effect", e.effect.0),
                e.amplifier.0,
                e.duration.0,
                e.flags
            )
        }),
        cb::REMOVE_MOB_EFFECT => decoded::<RemoveMobEffect>(body).map(|e| {
            format!(
                "remove_effect {} {}",
                n(e.entity_id.0),
                entry("minecraft:mob_effect", e.effect.0)
            )
        }),
        cb::PLAYER_POSITION => decoded::<PlayerPosition>(body).map(|p| {
            format!(
                "teleport ({}, {}, {}) yaw {} pitch {}",
                p.x, p.y, p.z, p.yaw, p.pitch
            )
        }),
        cb::SYSTEM_CHAT => SystemMessage::from_body(body)
            .map(|m| format!("chat {}", m.plain()))
            .map_err(|e| format!("<undecodable: {e}>")),
        cb::DISCONNECT => Ok(format!(
            "disconnect {}",
            Kicked::from_body(State::Play, body)
        )),
        cb::ADD_ENTITY => decoded::<AddEntity>(body).map(|a| {
            let kind = entry("minecraft:entity_type", a.entity_type.0);
            format!(
                "add_entity {} at ({}, {}, {}){}",
                n(a.entity_id.0),
                a.x,
                a.y,
                a.z,
                spawn_rotation(&kind, &a)
            )
        }),
        cb::REMOVE_ENTITIES => decoded::<RemoveEntities>(body).map(|r| {
            let ids: Vec<String> = r.entity_ids.iter().map(|id| n(id.0)).collect();
            format!("remove_entities {}", ids.join(" "))
        }),
        cb::COOLDOWN => decoded::<Cooldown>(body)
            .map(|c| format!("cooldown {} duration {}", c.group, c.duration.0)),
        cb::LEVEL_EVENT => decoded::<LevelEvent>(body).map(|e| {
            format!(
                "level_event {} at ({}, {}, {}) data {}{}",
                e.event,
                e.pos.x,
                e.pos.y,
                e.pos.z,
                e.data,
                if e.global { " global" } else { "" }
            )
        }),
        cb::EXPLODE => spawn_form::<Explode>(packet).map(|e| {
            let knockback = e
                .player_knockback
                .map_or_else(|| "-".to_owned(), |k| format!("({}, {}, {})", k.x, k.y, k.z));
            format!(
                "explode at ({}, {}, {}) r {} blocks {} knockback {knockback} sound {}{}",
                e.center.x,
                e.center.y,
                e.center.z,
                e.radius,
                e.block_count,
                e.explosion_sound
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), sound_name),
                if e.play_sound { "" } else { " silent" }
            )
        }),
        _ => Ok(format!("{} ({} bytes)", packet.name(), body.len())),
    };
    Some(match text {
        Ok(text) => text,
        Err(error) => format!("{} {error} {}", packet.name(), hex(body)),
    })
}

fn decoded<T: Decode>(body: &[u8]) -> Result<T, String> {
    decode_exact::<T>(body).map_err(|e| format!("<undecodable: {e}>"))
}

/// [`decoded`] for a packet whose layout the session's version decides.
fn spawn_form<T: Decode>(packet: &Captured) -> Result<T, String> {
    packet
        .decode_spawn_form()
        .map_err(|e| format!("<undecodable: {e}>"))
}

/// A registry entry name (`minecraft:` dropped), or `#id`.
fn entry(registry: &str, id: i32) -> String {
    u32::try_from(id)
        .ok()
        .and_then(|id| plank_items::registry::entry_of(registry, id))
        .map_or_else(
            || format!("#{id}"),
            |name| name.trim_start_matches("minecraft:").to_owned(),
        )
}

fn sound_name(sound: &SoundEventRef) -> String {
    match sound {
        SoundEventRef::Registry(id) => entry("minecraft:sound_event", *id),
        SoundEventRef::Direct { location, .. } => location.to_string(),
    }
}

fn source_name(source: i32) -> String {
    const NAMES: [&str; 11] = [
        "master", "music", "record", "weather", "block", "hostile", "neutral", "player", "ambient",
        "voice", "ui",
    ];
    usize::try_from(source)
        .ok()
        .and_then(|i| NAMES.get(i))
        .map_or_else(|| format!("#{source}"), |&name| name.to_owned())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// One rendered line made comparable between two servers (the differential suites, M10 design
/// §4): the sound pitches drawn at random ([`without_random_pitch`]) are dropped, entities other than the players lose their id
/// (`item#41` → `item`, an unknown `#41` → `#?`), and the attributes of an `update_attributes`
/// line are sorted (Paper's order inside the packet is a hash order that changes between server
/// starts, D21). Health, motion and every other number stay exact.
pub fn comparable(line: &str) -> String {
    let line = without_random_pitch(line);
    let mut out = String::with_capacity(line.len());
    for (index, word) in line.split(' ').enumerate() {
        if index > 0 {
            out.push(' ');
        }
        out.push_str(&anonymous(word));
    }
    if let Some(rest) = out.strip_prefix("attributes ")
        && let Some((entity, list)) = rest.split_once(' ')
    {
        let mut attributes: Vec<&str> = list.split("; ").collect();
        attributes.sort_unstable();
        return format!("attributes {entity} {}", attributes.join("; "));
    }
    out
}

/// `word` without an entity id suffix (`item#41` → `item`, `#41` → `#?`; punctuation kept).
fn anonymous(word: &str) -> String {
    let Some(hash) = word.find('#') else {
        return word.to_owned();
    };
    let digits = word[hash + 1..]
        .bytes()
        .take_while(u8::is_ascii_digit)
        .count();
    if digits == 0 {
        return word.to_owned();
    }
    let prefix = &word[..hash];
    let suffix = &word[hash + 1 + digits..];
    if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
        format!("{prefix}#?{suffix}")
    } else {
        format!("{prefix}{suffix}")
    }
}

/// The key of a state line (a value the server re-sends at the next player tick or tracker
/// pass: `set_health`, entity data, `update_attributes`, own inventory slots), or `None` for an
/// event line. State lines with the same key keep their order; lines of different keys may
/// leave in either order, one tick apart, as the real-time ticks fall.
pub fn state_key(line: &str) -> Option<String> {
    let words: Vec<&str> = line.split(' ').collect();
    let first = |n: usize| words.get(..n).map(|w| w.join(" "));
    match words.first().copied()? {
        "set_health" => Some("set_health".to_owned()),
        "data" => {
            let index = words.get(2)?.split('=').next()?;
            Some(format!("data {} {index}", words.get(1)?))
        }
        "attributes" => first(2),
        "container_slot" => first(4),
        "inventory" => first(3),
        _ => None,
    }
}

/// The [`comparable`] lines of `log` without their times, joined by ` | ` (`-` when empty):
/// the event lines in arrival order, then the state lines (see [`state_key`]) sorted by key
/// (stable, so each key keeps its own order), then `KICKED: <reason>` after a kick. This is the
/// one-tick tolerance of M10 design §4 for real-time scenarios: events and values are compared
/// exactly, and so is the order of the events and of each value's updates, while the
/// interleaving of re-sent values with each other and with the events is not.
pub fn comparable_log(log: &PlayerLog) -> String {
    // Item entities' own motion (a dropped item's random throw, its slide and landing) is not
    // combat: the entity suite compares it; here the item's spawn and data are enough.
    let all: Vec<String> = log
        .lines
        .iter()
        .map(|(_, l)| comparable(l))
        .filter(|l| !l.starts_with("motion item "))
        .collect();
    let (mut state, mut lines): (Vec<String>, Vec<String>) =
        all.into_iter().partition(|l| state_key(l).is_some());
    state.sort_by_cached_key(|l| state_key(l).unwrap_or_default());
    lines.extend(state);
    if let Some(reason) = &log.kicked {
        lines.push(format!("KICKED: {reason}"));
    }
    if lines.is_empty() {
        "-".to_owned()
    } else {
        lines.join(" | ")
    }
}

// =============================================================================================
// Comparison
// =============================================================================================

/// How a known difference between Paper and Plank shows in one row of a combat suite (the row
/// is a [`comparable_log`]: lines joined by ` | `). Each fix removes exactly the difference it
/// names, so everything else in the row is still compared exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    /// Plank's lines containing `plank` read `paper` instead (both texts must be present).
    Swap {
        /// The text in Paper's line.
        paper: &'static str,
        /// The text in Plank's line.
        plank: &'static str,
    },
    /// Paper has this line (more often) and Plank does not: Paper's surplus copies are dropped.
    PaperOnly(&'static str),
    /// Plank has this line (more often) and Paper does not: Plank's surplus copies are dropped.
    PlankOnly(&'static str),
    /// Lines containing this text may sit at another place in the row: they are taken out of
    /// both sides and compared on their own, in order.
    Unordered(&'static str),
    /// Paper's lines containing this text that Plank does not have (the same line, counted)
    /// are dropped: lines both sides have stay compared.
    PaperOnlyContaining(&'static str),
    /// Plank's lines containing this text that Paper does not have (the same line, counted)
    /// are dropped: lines both sides have stay compared.
    PlankOnlyContaining(&'static str),
    /// The word right after this text varies between runs (a random count, a real-time tick
    /// count): it reads `?` on both sides; the rest of each line stays compared.
    Varies(&'static str),
    /// A moving entity's velocity samples on a live server, where the tracker's phase is
    /// chance: `path` is the value of every tick from the push (its first entry) to rest
    /// (its last). On each side the lines starting with `of` must be the first entry, then
    /// every `every`th entry (the first gap may be shorter, and so may the gap to rest, which
    /// is sent once) and end at rest. Only then they are taken out of both sides; a sample
    /// off the path, at another spacing or missing stays and shows.
    Path {
        /// The start of the sample lines.
        of: &'static str,
        /// The value of every tick.
        path: &'static [&'static str],
        /// The ticks between two samples.
        every: usize,
    },
    /// The inner fix explains a real-time race that some runs do not show: it is applied like
    /// any fix, but a run where it changes no row is not reported as a pin without a row. The
    /// inner fix must stay narrow: a deterministic comparison is never weakened by it.
    MayVary(&'static Fix),
}

/// A pinned difference of a combat suite: the test, the rows (a label, or a prefix followed by
/// `*`), the fix and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownCombat {
    /// The test.
    pub test: &'static str,
    /// The row label, or a prefix followed by `*` (`*` alone: every row of the test).
    pub label: &'static str,
    /// What differs.
    pub fix: Fix,
    /// Why (documentation; `plank bug, reported` for bugs awaiting a fix).
    pub why: &'static str,
}

impl KnownCombat {
    fn covers(&self, test: &str, label: &str) -> bool {
        self.test == test
            && match self.label.strip_suffix('*') {
                Some(prefix) => label.starts_with(prefix),
                None => self.label == label,
            }
    }
}

/// Applies `fix` to one row's lines; returns whether it changed (or explained) anything.
fn apply_fix(fix: Fix, paper: &mut Vec<String>, plank: &mut Vec<String>) -> bool {
    match fix {
        Fix::Swap { paper: p, plank: q } => {
            if !paper.iter().any(|l| l.contains(p)) || !plank.iter().any(|l| l.contains(q)) {
                return false;
            }
            for line in plank.iter_mut().filter(|l| l.contains(q)) {
                *line = line.replace(q, p);
            }
            true
        }
        Fix::PaperOnly(line) => drop_surplus(paper, plank, line),
        Fix::PlankOnly(line) => drop_surplus(plank, paper, line),
        Fix::PaperOnlyContaining(text) => drop_unmatched(paper, plank, text),
        Fix::PlankOnlyContaining(text) => drop_unmatched(plank, paper, text),
        Fix::MayVary(inner) => apply_fix(*inner, paper, plank),
        Fix::Path { of, path, every } => {
            let follows = |lines: &[String]| on_path(lines, of, path, every);
            if !follows(paper) || !follows(plank) {
                return false;
            }
            paper.retain(|l| !l.starts_with(of));
            plank.retain(|l| !l.starts_with(of));
            true
        }
        Fix::Varies(text) => {
            let a = mask_after(paper, text);
            let b = mask_after(plank, text);
            a || b
        }
        Fix::Unordered(text) => {
            let at = |lines: &[String]| -> Vec<usize> {
                lines
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| l.contains(text))
                    .map(|(i, _)| i)
                    .collect()
            };
            let moved = at(paper) != at(plank);
            let take = |lines: &mut Vec<String>| -> Vec<String> {
                let (taken, kept): (Vec<String>, Vec<String>) =
                    lines.drain(..).partition(|l| l.contains(text));
                *lines = kept;
                taken
            };
            let (a, b) = (take(paper), take(plank));
            if a != b {
                paper.push(format!("[unordered] {}", a.join(" / ")));
                plank.push(format!("[unordered] {}", b.join(" / ")));
            }
            moved
        }
    }
}

/// Whether the lines of `lines` starting with `of` are samples of `path` ([`Fix::Path`]).
fn on_path(lines: &[String], of: &str, path: &[&str], every: usize) -> bool {
    let samples: Vec<&str> = lines
        .iter()
        .map(String::as_str)
        .filter(|l| l.starts_with(of))
        .collect();
    let (Some(&first), Some(&last), Some(&rest)) = (samples.first(), samples.last(), path.last())
    else {
        return false;
    };
    if path.first() != Some(&first) || last != rest {
        return false;
    }
    let mut at = 0;
    for (n, sample) in samples.iter().enumerate().skip(1) {
        let Some(gap) = path[at + 1..].iter().position(|p| p == sample) else {
            return false;
        };
        let gap = gap + 1;
        let free = n == 1 || *sample == rest;
        if gap > every || (!free && gap != every) {
            return false;
        }
        at += gap;
    }
    true
}

/// Drops the lines of `more` containing `text` that `other` does not have (each line of
/// `other` matches one copy).
fn drop_unmatched(more: &mut Vec<String>, other: &[String], text: &str) -> bool {
    let mut left: BTreeMap<&str, usize> = BTreeMap::new();
    for line in other.iter().filter(|l| l.contains(text)) {
        *left.entry(line.as_str()).or_default() += 1;
    }
    let before = more.len();
    more.retain(|l| {
        if !l.contains(text) {
            return true;
        }
        match left.get_mut(l.as_str()) {
            Some(n) if *n > 0 => {
                *n -= 1;
                true
            }
            _ => false,
        }
    });
    more.len() != before
}

/// Replaces the word after `text` by `?` in every line of `lines` containing it; returns
/// whether a line changed.
fn mask_after(lines: &mut [String], text: &str) -> bool {
    let mut changed = false;
    for line in lines.iter_mut() {
        let Some(at) = line.find(text) else {
            continue;
        };
        let start = at + text.len();
        let rest = &line[start..];
        let lead = rest.len() - rest.trim_start().len();
        let word = rest[lead..].find(' ').map_or(rest.len(), |end| lead + end);
        if &rest[lead..word] != "?" {
            *line = format!("{}{}?{}", &line[..start], &rest[..lead], &rest[word..]);
            changed = true;
        }
    }
    changed
}

/// Drops the copies of `line` that `more` has beyond `fewer`'s count.
fn drop_surplus(more: &mut Vec<String>, fewer: &[String], line: &str) -> bool {
    let count = |lines: &[String]| lines.iter().filter(|l| *l == line).count();
    let mut surplus = count(more).saturating_sub(count(fewer));
    if surplus == 0 {
        return false;
    }
    more.retain(|l| {
        if surplus > 0 && l == line {
            surplus -= 1;
            false
        } else {
            true
        }
    });
    true
}

/// Compares the rows of `test`: a row passes when both sides are equal after the fixes of
/// `known` that cover it (in list order); every pin of `test` must change at least one row.
/// Returns every problem found.
pub fn compare_combat(test: &str, rows: &[Row], known: &[KnownCombat]) -> Vec<String> {
    let mut failures = Vec::new();
    let mut used = BTreeSet::new();
    for row in rows {
        let mut paper: Vec<String> = row.paper.split(" | ").map(str::to_owned).collect();
        let mut plank: Vec<String> = row.plank.split(" | ").map(str::to_owned).collect();
        for (index, pin) in known.iter().enumerate() {
            if pin.covers(test, &row.label) && apply_fix(pin.fix, &mut paper, &mut plank) {
                used.insert(index);
            }
        }
        if paper != plank {
            failures.push(format!(
                "DIFFERENT {}\n  Paper: {}\n  Plank: {}\n  after the pins:\n  Paper: {}\n  Plank: {}",
                row.label,
                row.paper,
                row.plank,
                paper.join(" | "),
                plank.join(" | ")
            ));
        }
    }
    for (index, pin) in known.iter().enumerate() {
        if pin.test == test && !used.contains(&index) && !matches!(pin.fix, Fix::MayVary(_)) {
            failures.push(format!(
                "KNOWN DIFFERENCE WITHOUT A ROW {} {:?}",
                pin.label, pin.fix
            ));
        }
    }
    failures
}

/// Prints every row (values clipped) and panics with every problem [`compare_combat`] found.
pub fn assert_combat(test: &str, rows: &[Row], known: &[KnownCombat]) {
    for row in rows {
        let mark = if row.paper == row.plank { " " } else { "!" };
        println!(
            "{mark} {}\n   Paper: {}\n   Plank: {}",
            row.label,
            clip(&row.paper, 1200),
            clip(&row.plank, 1200)
        );
    }
    let failures = compare_combat(test, rows, known);
    println!(
        "{test}: {} rows compared, {} problems",
        rows.len(),
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{test}: {} problems\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// The `set_health` values of `log`, in order.
pub fn healths(log: &PlayerLog) -> Vec<f32> {
    log.lines
        .iter()
        .filter_map(|(_, l)| l.strip_prefix("set_health "))
        .filter_map(|rest| rest.split(' ').next()?.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use plank_protocol::Encode;
    use plank_protocol::packets::play::OptionalVarInt;

    use super::*;

    fn captured<P: Encode>(id: i32, packet: &P) -> Captured {
        let mut body = Vec::new();
        packet.encode(&mut body).unwrap();
        Captured {
            state: State::Play,
            id,
            body,
            version: plank_data::GameVersion::V26_3,
        }
    }

    #[test]
    fn a_record_ends_after_quiet_server_ticks() {
        // Nothing has come yet: the window runs from where it opened.
        let mut window = QuietWindow::new(8, 0);
        assert!(!window.observe(0, 0));
        assert!(!window.observe(0, 7));
        assert!(window.observe(0, 8));
        // A packet starts the count again at the tick it was noticed in, however many ticks
        // went by at once (a server that was held up and catches up).
        let mut window = QuietWindow::new(8, 0);
        assert!(!window.observe(5, 7));
        assert!(!window.observe(5, 14));
        assert!(!window.observe(6, 30));
        assert!(!window.observe(6, 37));
        assert!(window.observe(6, 38));
    }

    #[test]
    fn a_record_that_cannot_end_says_why() {
        // The server was held up: three ticks in all.
        let mut window = QuietWindow::new(8, 0);
        assert!(!window.observe(0, 3));
        assert_eq!(
            window.unended(3),
            "the server ran 3 ticks, of which 3 followed the last packet; 8 quiet ticks end \
             a record"
        );
        // Packets that do not stop.
        let mut window = QuietWindow::new(8, 0);
        assert!(!window.observe(40, 200));
        assert_eq!(
            window.unended(201),
            "the server ran 201 ticks, of which 1 followed the last packet; 8 quiet ticks end \
             a record"
        );
    }

    #[test]
    fn only_a_server_that_ran_ends_packets_that_never_stop() {
        assert!(!QuietWindow::endless(0));
        assert!(!QuietWindow::endless(99));
        assert!(QuietWindow::endless(100));
    }

    #[test]
    fn the_tick_counters_are_read_from_one_answer() {
        let answer = "Attacker has 12 [plank_ticks]Victim has 7 [plank_ticks]";
        assert_eq!(counter(answer, "Attacker"), Some(12));
        assert_eq!(counter(answer, "Victim"), Some(7));
        assert_eq!(counter(answer, "Observer"), None);
    }

    #[test]
    fn only_an_attack_and_a_punch_of_one_player_leave_together() {
        assert!(Act::attack("A", 1).swings_with(&Act::punch("A")));
        assert!(Act::punch("A").swings_with(&Act::attack("A", 1)));
        assert!(!Act::attack("A", 1).swings_with(&Act::punch("B")));
        assert!(!Act::attack("A", 1).swings_with(&Act::attack("A", 1)));
        assert!(!Act::punch("A").swings_with(&Act::punch("A")));
        assert!(!Act::stab("A").swings_with(&Act::punch("A")));
    }

    fn names() -> Names {
        let mut names = Names::default();
        names.insert(1, "Attacker");
        names.insert(2, "Victim");
        names
    }

    #[test]
    fn a_path_pin_takes_samples_of_the_path_only() {
        const PATH: &[&str] = &["v 8", "v 7", "v 6", "v 5", "v 4", "v 3", "v 0"];
        let known = [KnownCombat {
            test: "t",
            label: "*",
            fix: Fix::Path {
                of: "v ",
                path: PATH,
                every: 3,
            },
            why: "",
        }];
        let passes = |plank: &str| {
            let rows = [Row::new("push", "hit | v 8 | v 6 | v 3 | v 0", plank)];
            compare_combat("t", &rows, &known).is_empty()
        };
        assert!(passes("v 8 | hit | v 7 | v 4 | v 0"), "another phase");
        assert!(passes("hit | v 8 | v 5 | v 0"), "a third phase");
        assert!(!passes("hit | v 8 | v 6 | v 4 | v 0"), "another spacing");
        assert!(!passes("hit | v 8 | v 6 | v 2 | v 0"), "off the path");
        assert!(!passes("hit | v 7 | v 4 | v 0"), "no push");
        assert!(!passes("hit | v 8 | v 6 | v 3"), "not at rest");
        assert!(!passes("hit"), "no samples");
    }

    #[test]
    fn a_lowered_hand_needs_the_raised_one_first() {
        let flags = |id: i32, value: u8| {
            captured(
                cb::SET_ENTITY_DATA,
                &SetEntityData {
                    entity_id: VarInt(id),
                    items: vec![play::EntityDataItem {
                        index: 8,
                        value: EntityDataValue::Byte(value),
                    }],
                },
            )
        };
        assert!(!hand_lowered(&[], 7));
        assert!(!hand_lowered(&[flags(7, 2)], 7));
        assert!(!hand_lowered(&[flags(7, 3)], 7));
        assert!(!hand_lowered(&[flags(7, 3), flags(8, 2)], 7));
        assert!(hand_lowered(&[flags(7, 3), flags(7, 2)], 7));
        assert!(!hand_lowered(&[flags(7, 3), flags(7, 2), flags(7, 3)], 7));
    }

    #[test]
    fn renders_a_hit() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let player_attack = i32::try_from(
            plank_items::registry::id_of("minecraft:damage_type", "minecraft:player_attack")
                .unwrap(),
        )
        .unwrap();
        let damage = captured(
            cb::DAMAGE_EVENT,
            &DamageEvent {
                entity_id: VarInt(2),
                source_type: VarInt(player_attack),
                source_cause_id: OptionalVarInt(Some(1)),
                source_direct_id: OptionalVarInt(Some(1)),
                source_position: None,
            },
        );
        assert_eq!(
            render_packet(&damage, &names()).unwrap(),
            "damage_event Victim type player_attack cause Attacker direct Attacker"
        );
        let health = captured(
            cb::SET_HEALTH,
            &SetHealth {
                health: 13.0,
                food: VarInt(20),
                saturation: 5.0,
            },
        );
        assert_eq!(
            render_packet(&health, &names()).unwrap(),
            "set_health 13 food 20 saturation 5"
        );
        let event = captured(cb::ENTITY_EVENT, &EntityEvent::new(7, 35));
        assert_eq!(
            render_packet(&event, &names()).unwrap(),
            "entity_event #7 35"
        );
    }

    #[test]
    fn leaves_movement_out_and_flags_bad_bodies() {
        let keep_alive = Captured {
            state: State::Play,
            id: cb::KEEP_ALIVE,
            body: vec![0; 8],
            version: plank_data::GameVersion::V26_3,
        };
        assert_eq!(render_packet(&keep_alive, &names()), None);
        let truncated = Captured {
            state: State::Play,
            id: cb::SET_HEALTH,
            body: vec![0x41],
            version: plank_data::GameVersion::V26_3,
        };
        let line = render_packet(&truncated, &names()).unwrap();
        assert!(line.contains("undecodable"), "{line}");
    }

    #[test]
    fn healths_are_read_back() {
        let log = PlayerLog {
            name: "Victim".to_owned(),
            from: 0,
            to: 2,
            lines: vec![
                (3, "set_health 13 food 20 saturation 5".to_owned()),
                (5, "sound x".to_owned()),
                (9, "set_health 12.5 food 20 saturation 5".to_owned()),
            ],
            kicked: None,
        };
        assert_eq!(healths(&log), vec![13.0, 12.5]);
    }

    #[test]
    fn names_learn_spawned_entities() {
        let stand = i32::try_from(
            plank_items::registry::id_of("minecraft:entity_type", "minecraft:armor_stand").unwrap(),
        )
        .unwrap();
        let add = captured(
            cb::ADD_ENTITY,
            &AddEntity {
                entity_id: VarInt(40),
                uuid: uuid::Uuid::nil(),
                entity_type: VarInt(stand),
                x: 0.0,
                y: 0.0,
                z: 0.0,
                velocity: LpVec3::ZERO,
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: VarInt(0),
            },
        );
        let mut names = names();
        names.learn(&[add]);
        assert_eq!(names.name(40), "armor_stand#40");
        assert_eq!(names.name(1), "Attacker");
        assert_eq!(names.name(99), "#99");
    }

    #[test]
    fn comparable_lines_drop_randomness_and_ids() {
        assert_eq!(
            comparable(
                "sound entity.player.attack.strong player at (1, -60, 0.5) volume 1 pitch 0.913"
            ),
            "sound entity.player.attack.strong player at (1, -60, 0.5) volume 1 pitch 0.913"
        );
        assert_eq!(
            comparable("add_entity item#41 at (0.5, -59, 3.5)"),
            "add_entity item at (0.5, -59, 3.5)"
        );
        assert_eq!(comparable("entity_event #7 35"), "entity_event #? 35");
        assert_eq!(
            comparable("remove_entities armor_stand#12 item#13"),
            "remove_entities armor_stand item"
        );
        assert_eq!(
            comparable(
                "attributes Attacker movement_speed base 0.1 []; attack_speed base 4 [minecraft:base_attack_speed -2.4 op 0]"
            ),
            "attributes Attacker attack_speed base 4 [minecraft:base_attack_speed -2.4 op 0]; movement_speed base 0.1 []"
        );
        let log = PlayerLog {
            name: "Victim".to_owned(),
            from: 0,
            to: 0,
            lines: vec![
                (3, "set_health 13 food 20 saturation 5".to_owned()),
                (
                    4,
                    "damage_event Victim type generic cause - direct -".to_owned(),
                ),
                (5, "data Victim 9=Float(13.0)".to_owned()),
                (6, "data Attacker 0=Byte(8)".to_owned()),
                (
                    7,
                    "sound entity.player.hurt player at (0, 0, 0) volume 1 pitch 1.2".to_owned(),
                ),
                (8, "data Attacker 0=Byte(0)".to_owned()),
            ],
            kicked: Some("bye".to_owned()),
        };
        assert_eq!(
            comparable_log(&log),
            "damage_event Victim type generic cause - direct - | \
             sound entity.player.hurt player at (0, 0, 0) volume 1 | data Attacker 0=Byte(8) | \
             data Attacker 0=Byte(0) | data Victim 9=Float(13.0) | \
             set_health 13 food 20 saturation 5 | KICKED: bye"
        );
        assert_eq!(
            state_key("container_slot 0 slot 36 1 diamond_sword").as_deref(),
            Some("container_slot 0 slot 36")
        );
        assert_eq!(
            state_key("attributes Attacker attack_speed base 4 []").as_deref(),
            Some("attributes Attacker")
        );
        assert_eq!(state_key("motion Victim (0, 0, 0)"), None);
    }

    #[test]
    fn known_fixes_remove_only_their_difference() {
        let known = [
            KnownCombat {
                test: "t",
                label: "*",
                fix: Fix::Unordered(" 9=Float("),
                why: "",
            },
            KnownCombat {
                test: "t",
                label: "hit @*",
                fix: Fix::Swap {
                    paper: "yaw 89.99999",
                    plank: "yaw 90",
                },
                why: "",
            },
            KnownCombat {
                test: "t",
                label: "hit @Observer",
                fix: Fix::PaperOnly("motion Victim (0, -0.0784, 0)"),
                why: "",
            },
        ];
        let rows = [
            Row::new(
                "hit @Victim",
                "hurt_animation Victim yaw 89.99999 | data Victim 9=Float(13.0) | set_health 13",
                "hurt_animation Victim yaw 90 | set_health 13 | data Victim 9=Float(13.0)",
            ),
            Row::new(
                "hit @Observer",
                "sound a | motion Victim (0, -0.0784, 0) | data Victim 9=Float(13.0)",
                "sound a | data Victim 9=Float(13.0)",
            ),
        ];
        assert_eq!(compare_combat("t", &rows, &known), Vec::<String>::new());
        // A further difference in a pinned row still fails, and so does a different value of
        // an unordered line.
        let rows = [
            Row::new(
                "hit @Victim",
                "hurt_animation Victim yaw 89.99999 | data Victim 9=Float(13.0) | set_health 13",
                "hurt_animation Victim yaw 90 | set_health 12 | data Victim 9=Float(13.0)",
            ),
            Row::new(
                "hit @Observer",
                "sound a | motion Victim (0, -0.0784, 0) | data Victim 9=Float(13.0)",
                "sound a | data Victim 9=Float(12.0)",
            ),
        ];
        let failures = compare_combat("t", &rows, &known);
        assert_eq!(failures.len(), 2, "{failures:#?}");
        // Pins that explain nothing are reported.
        let rows = [Row::new("other", "x", "x")];
        let failures = compare_combat("t", &rows, &known);
        assert_eq!(failures.len(), 3, "{failures:#?}");
        assert!(
            failures
                .iter()
                .all(|f| f.starts_with("KNOWN DIFFERENCE WITHOUT A ROW"))
        );
    }

    #[test]
    fn containing_and_varying_fixes_keep_the_rest_compared() {
        let known = [
            KnownCombat {
                test: "t",
                label: "*",
                fix: Fix::PaperOnlyContaining("sound step"),
                why: "",
            },
            KnownCombat {
                test: "t",
                label: "*",
                fix: Fix::PlankOnlyContaining("motion "),
                why: "",
            },
            KnownCombat {
                test: "t",
                label: "*",
                fix: Fix::Varies("blocks"),
                why: "",
            },
        ];
        let rows = [Row::new(
            "burst",
            "explode blocks 282 r 3 | sound step at 1 | motion A (0, 1, 0) | sound step at 2",
            "explode blocks 289 r 3 | motion A (0, 1, 0) | motion A (0, 2, 0)",
        )];
        assert_eq!(compare_combat("t", &rows, &known), Vec::<String>::new());
        // A line both sides have stays compared, and so does the rest of a varying line.
        let rows = [Row::new(
            "burst",
            "explode blocks 282 r 3 | sound step at 1 | motion A (0, 1, 0)",
            "explode blocks 289 r 4 | sound other | motion A (0, 2, 0)",
        )];
        let failures = compare_combat("t", &rows, &known);
        assert_eq!(failures.len(), 1, "{failures:#?}");
        assert!(
            failures[0].contains("explode blocks ? r 4"),
            "{failures:#?}"
        );
    }

    #[test]
    fn may_vary_fixes_need_no_row_but_keep_the_comparison() {
        let known = [KnownCombat {
            test: "t",
            label: "*",
            fix: Fix::MayVary(&Fix::Unordered("motion A")),
            why: "",
        }];
        // The race shows: the line sits at another place on one side.
        let rows = [Row::new(
            "race",
            "a | motion A (0, 1, 0) | b",
            "a | b | motion A (0, 1, 0)",
        )];
        assert_eq!(compare_combat("t", &rows, &known), Vec::<String>::new());
        // The race does not show in this run: the pin is not reported.
        let rows = [Row::new("calm", "a | b", "a | b")];
        assert_eq!(compare_combat("t", &rows, &known), Vec::<String>::new());
        // A different value, or another difference, still fails.
        let rows = [
            Row::new(
                "value",
                "a | motion A (0, 1, 0) | b",
                "a | b | motion A (0, 2, 0)",
            ),
            Row::new("other", "a | b", "a | c"),
        ];
        assert_eq!(compare_combat("t", &rows, &known).len(), 2);
    }

    #[test]
    fn renders_cooldowns_and_level_events_on_request() {
        let names = names();
        let cooldown = captured(
            cb::COOLDOWN,
            &Cooldown {
                group: "minecraft:shield".parse().unwrap(),
                duration: VarInt(100),
            },
        );
        assert_eq!(
            render_packet(&cooldown, &names).unwrap(),
            "cooldown minecraft:shield duration 100"
        );
        let event = captured(
            cb::LEVEL_EVENT,
            &LevelEvent {
                event: 2013,
                pos: BlockPos::new(2, -61, 0),
                data: 750,
                global: false,
            },
        );
        assert_eq!(render_packet(&event, &names), None);
        assert_eq!(
            render_packet_with(&event, &names, &[cb::LEVEL_EVENT]).unwrap(),
            "level_event 2013 at (2, -61, 0) data 750"
        );
    }

    #[test]
    fn act_texts() {
        let names = names();
        assert_eq!(
            Act::attack("Attacker", 2).text(&names),
            "Attacker attack Victim"
        );
        assert_eq!(Act::wait_ms(250).text(&names), "wait 250 ms");
        assert_eq!(
            Act::use_item("Victim", InteractionHand::OffHand, 90.0, 0.0).text(&names),
            "Victim use_item OffHand yaw 90 pitch 0"
        );
        assert_eq!(Act::release("Victim").text(&names), "Victim release");
        assert_eq!(Act::stab("Attacker").text(&names), "Attacker stab");
        assert_eq!(
            Act::interact("Attacker", 2, [0.0, 1.8, 0.0], true).text(&names),
            "Attacker interact Victim MainHand at (0, 1.8, 0) sneak true"
        );
    }
}
