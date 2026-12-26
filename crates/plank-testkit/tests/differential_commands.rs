//! M6 W3: commands on Plank and on a throwaway Paper 26.3, driven by the same inputs.
//!
//! Each test runs one script against an in-process Plank (RCON enabled) and against a
//! throwaway Paper (flat, offline), both at the same time on two threads, records what the
//! RCON client and the test clients observed as `(label, value)` rows, and compares the rows.
//! After each action every player is read at once until no packet a row shows arrived for a
//! quiet period ([`QUIET`]). Values are normalised so only
//! meaning is compared: text components are rendered as canonical SNBT (sorted keys), admin
//! files as sets of entries, command trees as canonical subtrees, and volatile values (ids,
//! timestamps, timings, dates) are masked where a row says so.
//!
//! Where Paper and Plank differ on purpose (or Plank is not there yet), [`KNOWN`] pins both
//! values with the reason, so a change on either side is noticed. Everything else must be
//! equal.
//!
//! * [`commands_differential`]: trees per op level (vanilla subtree of Paper's tree: its
//!   `minecraft:` copies, without Bukkit/Paper commands), feedback and errors of every
//!   command group, selectors, suggestions, op broadcasts (`[Rcon: ...]`, `[Name: ...]`),
//!   `/op` and `/deop` (entity event and tree), `/tick` packets, RCON answers and runtime
//!   kicks (`/kick`, `/ban`, `/ban-ip`).
//! * [`admin_files_differential`]: the four admin list files written by each server for the
//!   same RCON commands (set comparison), each server loading the other's files (plus edge
//!   entries) and saving them again, and the login refusals (ban with reason and expiry, not
//!   whitelisted, IP ban, full server, check order).
//! * [`rcon_level_differential`] (both versions): with the world spawn in the nether, the
//!   level and position an RCON command runs at.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_commands::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Each test is one linear script.
#![allow(clippy::too_many_lines)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use plank_config::PlankConfig;
use plank_data::GameVersion;
use plank_nbt::Tag;
use plank_net::RconSettings;
use plank_protocol::State;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::configuration::RegistryData;
use plank_protocol::packets::play::block::InteractionHand;
use plank_protocol::packets::play::{
    AddEntity, ChunksBiomes, ClientCommand, ClientCommandAction, CommandNodeKind, Commands,
    DisguisedChat, EntityEvent, InitializeBorder, Interact, LevelChunkWithLight, LevelParticles,
    NumberFormat, PlayerChat, PlayerInput, PlayerLookAt, PlayerPosition, PlayerRotation,
    ResetScore, SetBorderCenter, SetBorderLerpSize, SetBorderSize, SetBorderWarningDelay,
    SetBorderWarningDistance, SetCamera, SetDisplayObjective, SetObjective, SetPassengers,
    SetPlayerTeam, SetScore, ShowDialog, Sound, SoundEventRef, StopSound, SwingAnimation,
    TickingState, TickingStep, Waypoint, game_event, input_flags,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_protocol::{Decode, decode_exact};
use plank_testkit::client::{
    Captured, JoinTrace, Kicked, KnownPacks, LoginOptions, Session, SystemMessage,
};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, ensure_paper_26_4, launch_config_with, paper_26_4_props,
    reference_settings, reference_world, start_plank_launch, with_dimensions,
};
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayExtras, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_types::{BlockPos, offline_uuid};

const VIEW_DISTANCE: u8 = 2;
/// Quiet period after an action before its packets count as complete: no packet a row shows
/// (see [`is_signal`]) for this long. Measured: both servers send everything a step causes
/// within one tick of the action or of the previous such packet (Paper within 45 ms, Plank
/// about 50 ms); the longest gap seen, 150 ms, is the test client's own teleport confirmation
/// delay. On a loaded host Paper can deliver a command's messages more than half a second
/// late (they land in the next action's row), so the window is generous.
const QUIET: Duration = Duration::from_millis(1500);
/// Upper bound of one drain (a weather change keeps it busy for 5 s).
const MAX: Duration = Duration::from_secs(5);
/// How long a suggestion request may stay unanswered before it counts as "no answer"
/// (measured answers: Paper within 10 ms, Plank within 50 ms). The wait ends with the
/// answer, so only a request that is never answered takes this long.
const SUGGEST_WAIT: Duration = Duration::from_secs(10);
/// How long the rain may take to stop after a command: it takes about 80 ticks,
/// which a slow server does not run within [`MAX`].
const WEATHER_WAIT: Duration = Duration::from_secs(30);
/// How long the chunk of a player who left it may stay loaded (both servers keep it for
/// about ten seconds).
const UNLOAD_WAIT: Duration = Duration::from_secs(60);
/// How long a forced chunk of the nether may take to load (it may have to be generated).
const NETHER_WAIT: Duration = Duration::from_secs(60);
/// How long a profile lookup may stay unanswered (it asks Mojang's service).
const LOOKUP_WAIT: Duration = Duration::from_secs(30);

/// The lines of the in-process server's log that report a failed profile lookup. Not tied
/// to a row: a failed answer is cached for ten minutes, so a later row can fail without a
/// new request and a new line. Each test runs in its own process, and only one looks
/// profiles up.
static FAILED_LOOKUPS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Prints the log like the test writer does and keeps [`FAILED_LOOKUPS`].
struct LogTee;

impl std::io::Write for LogTee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        print!("{text}");
        if text.contains("profile lookup failed") {
            FAILED_LOOKUPS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(text.into_owned());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Prints the in-process server's log with the test output (once per test binary).
fn log_to_stdout() {
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_writer(|| LogTee)
        .try_init();
}

/// Whether the log says that the outside service refused Plank's lookup by `kind`, or
/// could not be reached: status 429, a server error or no connection. A lookup by name
/// asks for the id and then for the profile, a lookup by id for the profile only.
fn plank_was_refused(kind: &str, log: &[String]) -> bool {
    let requests: &[&str] = if kind == "name" {
        &["name", "profile"]
    } else {
        &["profile"]
    };
    log.iter().any(|line| {
        requests.iter().any(|request| {
            let marker = format!("profile lookup failed ({request}): ");
            line.split_once(&marker).is_some_and(|(_, reason)| {
                let reason = reason.trim();
                reason == "no connection"
                    || reason == "HTTP status 429"
                    || reason.strip_prefix("HTTP status ").is_some_and(|status| {
                        status.parse::<u16>().is_ok_and(|s| (500..600).contains(&s))
                    })
            })
        })
    })
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Runs `half` for Plank and for Paper at the same time, on one thread (with its own
/// runtime) each, and returns `(paper, plank)`. The halves share nothing: Plank runs
/// in-process, Paper in its own container, and each script only talks to its own server.
fn on_both<T: Send>(half: impl Fn(Kind) -> T + Sync) -> (T, T) {
    let half = &half;
    std::thread::scope(|scope| {
        let spawn = |kind: Kind| {
            std::thread::Builder::new()
                .name(format!("{kind:?}"))
                .spawn_scoped(scope, move || half(kind))
                .unwrap()
        };
        let plank = spawn(Kind::Plank);
        let paper = spawn(Kind::Paper);
        match (paper.join(), plank.join()) {
            (Ok(paper), Ok(plank)) => (paper, plank),
            (Err(panic), _) | (_, Err(panic)) => std::panic::resume_unwind(panic),
        }
    })
}

// ---------------------------------------------------------------------------------------------
// The servers
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Paper,
    Plank,
}

/// What a server starts with.
#[derive(Debug, Clone, Default)]
struct Setup {
    /// Files in the server folder before the first start (admin lists).
    files: Vec<(String, String)>,
    /// `max-players`, when not the default.
    max_players: Option<u32>,
    /// The game version both servers speak (26.3 by default).
    version: GameVersion,
    /// Whether the nether and the end are loaded.
    dimensions: bool,
}

#[allow(
    clippy::large_enum_variant,
    reason = "one harness value per test; boxing buys nothing"
)]
enum Server {
    Paper(ThrowawayPaper),
    Plank(PlankUnderTest),
}

impl Server {
    fn start(kind: Kind, setup: &Setup) -> Self {
        let server = match kind {
            Kind::Paper => {
                let world = tempfile::tempdir().unwrap();
                let mut props = if setup.version == GameVersion::V26_4 {
                    ensure_paper_26_4().expect("the 26.4 reference container");
                    paper_26_4_props(VIEW_DISTANCE)
                } else {
                    PaperProps::flat(VIEW_DISTANCE)
                };
                if setup.dimensions {
                    props = props.with_dimensions();
                }
                if let Some(max) = setup.max_players {
                    props = props.with_env("MAX_PLAYERS", &max.to_string());
                }
                let extras = setup
                    .files
                    .iter()
                    .fold(ThrowawayExtras::default(), |extras, (name, text)| {
                        extras.file(name, text.as_bytes())
                    });
                let paper =
                    ThrowawayPaper::start_with(&world.path().join("new"), &props, &extras).unwrap();
                println!("Paper build: {}", paper.build());
                Self::Paper(paper)
            }
            Kind::Plank => {
                let world = TempWorld::empty().unwrap();
                for (name, text) in &setup.files {
                    fs::write(world.server_dir().join(name), text).unwrap();
                }
                let mut settings = reference_settings();
                settings.view_distance = VIEW_DISTANCE;
                settings.simulation_distance = VIEW_DISTANCE;
                if let Some(max) = setup.max_players {
                    settings.max_players = max;
                }
                let mut config = reference_world(world.path());
                if setup.dimensions {
                    config = with_dimensions(config);
                }
                let mut plank = PlankConfig::default();
                plank.world.game_version = setup.version;
                let mut launch = launch_config_with(&world, settings, config, None, plank).unwrap();
                launch.rcon = Some(RconSettings {
                    bind: SocketAddr::from(([127, 0, 0, 1], 0)),
                    password: THROWAWAY_RCON_PASSWORD.to_owned(),
                });
                Self::Plank(start_plank_launch(world, launch).unwrap())
            }
        };
        // Same world rules on both (Plank stores the rules it does not simulate); Paper's
        // flat world also generates animals with its chunks.
        let mut rcon = server.connect();
        for rule in [
            "gamerule spawn_mobs false",
            "gamerule spawn_monsters false",
            "gamerule mob_drops false",
            "gamerule respawn_radius 0",
        ] {
            rcon.command(rule).unwrap();
        }
        if server.kind() == Kind::Paper {
            // With no player online the measured runs had none loaded (the kill finds no
            // entity). Mobs still dying when the players join only send entity packets, which
            // no settle waits for.
            rcon.command("kill @e[type=!minecraft:player]").unwrap();
        }
        server
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Paper(_) => Kind::Paper,
            Self::Plank(_) => Kind::Plank,
        }
    }

    fn addr(&self) -> SocketAddr {
        match self {
            Self::Paper(paper) => paper.addr(),
            Self::Plank(plank) => plank.local_addr(),
        }
    }

    fn rcon_target(&self) -> RconTarget {
        match self {
            Self::Paper(paper) => paper.rcon_target(),
            Self::Plank(plank) => {
                RconTarget::new(plank.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD)
            }
        }
    }

    fn connect(&self) -> Rcon {
        self.rcon_target()
            .wait_ready(Duration::from_secs(60))
            .unwrap()
    }

    /// A file of the server folder (`""` when it does not exist).
    fn read_file(&self, name: &str) -> String {
        match self {
            Self::Paper(paper) => {
                let dir = tempfile::tempdir().unwrap();
                let dest = dir.path().join(name);
                match paper.copy_out(&format!("/data/{name}"), &dest) {
                    Ok(()) => fs::read_to_string(&dest).unwrap(),
                    Err(_) => String::new(),
                }
            }
            Self::Plank(plank) => {
                fs::read_to_string(plank.server_dir().join(name)).unwrap_or_default()
            }
        }
    }

    /// Waits until the admin lists changed by the commands so far are on disk: Paper writes
    /// each change before it answers, Plank's writer is asynchronous. Polls the files until
    /// `settled` holds for every one (30 s at most), instead of sleeping a fixed time.
    fn wait_for_lists(&self, settled: impl Fn(&str, &str) -> bool) {
        if self.kind() != Kind::Plank {
            return;
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            let current: Vec<(&'static str, String)> = ADMIN_FILES
                .iter()
                .map(|name| (*name, self.read_file(name)))
                .collect();
            if current.iter().all(|(name, text)| settled(name, text)) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the admin lists did not settle in 30 s: {current:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The input as typed on this server: Paper's `help` is Bukkit's, so the vanilla one is
    /// reached through its `minecraft:` name (the only input that differs).
    fn input(&self, command: &str) -> String {
        match (self.kind(), command.strip_prefix("help")) {
            (Kind::Paper, Some(rest)) if rest.is_empty() || rest.starts_with(' ') => {
                format!("minecraft:help{rest}")
            }
            _ => command.to_owned(),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Canonical renderings
// ---------------------------------------------------------------------------------------------

/// An optional text component as canonical SNBT (`~` when absent).
fn opt_text(component: Option<&plank_types::TextComponent>) -> String {
    component.map_or_else(
        || "~".to_owned(),
        |c| canon(&plank_protocol::text::to_nbt(c)),
    )
}

/// An optional number format (`~` when absent).
fn opt_format(format: Option<&NumberFormat>) -> String {
    match format {
        None => "~".to_owned(),
        Some(NumberFormat::Blank) => "blank".to_owned(),
        Some(NumberFormat::Styled(style)) => {
            format!(
                "styled {}",
                canon(&plank_protocol::text::style_to_nbt(style))
            )
        }
        Some(NumberFormat::Fixed(text)) => {
            format!("fixed {}", canon(&plank_protocol::text::to_nbt(text)))
        }
    }
}

/// A text component (network NBT) as canonical SNBT: compound keys sorted, `{text: "x"}` and
/// the `{"": x}` wrapper of mixed lists written as their content.
fn canon(tag: &Tag) -> String {
    match tag {
        Tag::Byte(v) => format!("{v}b"),
        Tag::Short(v) => format!("{v}s"),
        Tag::Int(v) => v.to_string(),
        Tag::Long(v) => format!("{v}L"),
        Tag::Float(v) => format!("{v}f"),
        Tag::Double(v) => format!("{v}d"),
        Tag::String(s) => format!("{s:?}"),
        Tag::List(items) => format!(
            "[{}]",
            items.iter().map(canon).collect::<Vec<_>>().join(", ")
        ),
        Tag::Compound(c) => {
            if c.len() == 1 {
                if let Some(inner) = c.get("") {
                    return canon(inner);
                }
                if let Some(text @ Tag::String(_)) = c.get("text") {
                    return canon(text);
                }
            }
            let mut entries: Vec<(&str, &Tag)> = c.iter().collect();
            entries.sort_by_key(|(k, _)| *k);
            format!(
                "{{{}}}",
                entries
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", canon(v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        other => format!("{other:?}"),
    }
}

/// A JSON text component (login refusals) in the same canonical form as [`canon`].
fn canon_json(value: &serde_json::Value) -> String {
    use serde_json::Value;
    match value {
        Value::String(s) => format!("{s:?}"),
        Value::Bool(b) => format!("{}b", u8::from(*b)),
        Value::Number(n) => n.to_string(),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(canon_json).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => {
            if let (1, Some(text @ Value::String(_))) = (map.len(), map.get("text")) {
                return canon_json(text);
            }
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(k, _)| *k);
            format!(
                "{{{}}}",
                entries
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", canon_json(v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        Value::Null => "null".to_owned(),
    }
}

/// Every run of ASCII digits replaced by `#`.
fn mask_digits(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_digits = false;
    for c in text.chars() {
        if c.is_ascii_digit() {
            if !in_digits {
                out.push('#');
            }
            in_digits = true;
        } else {
            out.push(c);
            in_digits = false;
        }
    }
    out
}

/// A login refusal: the reason component in canonical form, with expiry dates (in the
/// server's time zone) replaced by `<date>`.
fn refusal_text(kicked: &Kicked) -> String {
    let rendered = kicked
        .json
        .as_deref()
        .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .map_or_else(
            || format!("<undecodable: {:?}>", kicked.json),
            |v| canon_json(&v),
        );
    mask_dates(&rendered)
}

/// Replaces `yyyy-MM-dd at HH:mm:ss <zone>` (inside a quoted string) by `<date>`.
fn mask_dates(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(" at ") {
        let start = at.saturating_sub(10);
        let date = &rest[start..at];
        let looks_like_date = date.len() == 10
            && date.chars().enumerate().all(|(i, c)| {
                if i == 4 || i == 7 {
                    c == '-'
                } else {
                    c.is_ascii_digit()
                }
            });
        if !looks_like_date {
            out.push_str(&rest[..at + 4]);
            rest = &rest[at + 4..];
            continue;
        }
        out.push_str(&rest[..start]);
        out.push_str("<date>");
        let tail = &rest[at..];
        let end = tail.find('"').unwrap_or(tail.len());
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// The `minecraft:chat_type` entries the server sent in configuration, in network id order.
fn chat_types(trace: &JoinTrace) -> Vec<String> {
    trace
        .in_state(State::Configuration)
        .filter(|p| p.id == plank_protocol::ids_26_3::configuration::clientbound::REGISTRY_DATA)
        .filter_map(|p| decode_exact::<RegistryData>(&p.body).ok())
        .find(|r| r.registry.to_string() == "minecraft:chat_type")
        .map_or_else(Vec::new, |r| {
            r.entries.iter().map(|e| e.id.to_string()).collect()
        })
}

/// A chat type id as the name it has in the server's own registry.
fn chat_type(types: &[String], id: i32) -> String {
    usize::try_from(id)
        .ok()
        .and_then(|i| types.get(i))
        .cloned()
        .unwrap_or_else(|| format!("#{id}"))
}

/// The packets of a step that matter for commands, one line each, in order.
fn events(trace: &JoinTrace, from: usize) -> Vec<String> {
    let own = trace.own_entity_id();
    let types = chat_types(trace);
    trace
        .packets
        .iter()
        .skip(from)
        .filter_map(|packet| line(packet, own, &types))
        .collect()
}

/// Whether a packet keeps a settle going: every packet [`events`] shows, plus the rain and
/// thunder level changes it hides (a weather change in progress sends one every tick until
/// its start or stop event, which is shown). Periodic packets (keep-alives, time and latency
/// updates) and the rest (chunks, entity motion) do not count.
fn is_signal(packet: &Captured, own: Option<i32>) -> bool {
    packet.state == State::Play && (packet.id == cb::GAME_EVENT || line(packet, own, &[]).is_some())
}

/// An entity id as `self`/`other` (`own`: the receiving player's entity id).
fn norm_id(id: i32, own: Option<i32>) -> String {
    if Some(id) == own {
        "self".to_owned()
    } else {
        "other".to_owned()
    }
}

/// The line [`events`] shows for one packet (`own`: the player's entity id, `types`: its
/// chat type registry), or `None` for a packet it leaves out.
fn line(packet: &Captured, own: Option<i32>, types: &[String]) -> Option<String> {
    if packet.state != State::Play {
        return None;
    }
    let body = &packet.body;
    let line = match packet.id {
        cb::SYSTEM_CHAT => match SystemMessage::from_body(body) {
            Ok(m) => format!(
                "system{} {}",
                if m.overlay { "(overlay)" } else { "" },
                canon(&m.component)
            ),
            Err(e) => format!("system <{e}>"),
        },
        cb::PLAYER_CHAT => match decode_exact::<PlayerChat>(body) {
            Ok(chat) => format!(
                "player_chat type {} {:?} unsigned {:?} name {:?} target {:?}",
                chat_type(types, chat.chat_type.chat_type),
                chat.body.content,
                chat.unsigned_content,
                chat.chat_type.name,
                chat.chat_type.target_name
            ),
            Err(e) => format!("player_chat <{e}>"),
        },
        cb::DISGUISED_CHAT => match decode_exact::<DisguisedChat>(body) {
            Ok(chat) => format!(
                "disguised_chat type {} {:?} name {:?} target {:?}",
                chat_type(types, chat.chat_type.chat_type),
                chat.message,
                chat.chat_type.name,
                chat.chat_type.target_name
            ),
            Err(e) => format!("disguised_chat <{e}>"),
        },
        cb::ENTITY_EVENT => match decode_exact::<EntityEvent>(body) {
            Ok(e) if Some(e.entity_id) == own && (24..=28).contains(&e.event) => {
                format!("entity_event {}", e.event)
            }
            _ => return None,
        },
        cb::COMMANDS => "commands".to_owned(),
        cb::TICKING_STATE => match decode_exact::<TickingState>(body) {
            Ok(t) => format!("ticking_state rate {} frozen {}", t.tick_rate, t.frozen),
            Err(e) => format!("ticking_state <{e}>"),
        },
        cb::TICKING_STEP => match decode_exact::<TickingStep>(body) {
            Ok(t) => format!("ticking_step {}", t.steps.0),
            Err(e) => format!("ticking_step <{e}>"),
        },
        cb::PLAYER_POSITION => match decode_exact::<PlayerPosition>(body) {
            Ok(p) => format!(
                "player_position {} {} {} rot {} {} relative {:#x}",
                p.x, p.y, p.z, p.yaw, p.pitch, p.relative
            ),
            Err(e) => format!("player_position <{e}>"),
        },
        // Entity ids are normalised to self/other: the allocation order is the same
        // script on both servers, but the absolute ids need not agree.
        cb::SWING_ANIMATION => match decode_exact::<SwingAnimation>(body) {
            Ok(s) => format!(
                "swing_animation {} hand {} kind {} duration {}",
                norm_id(s.entity_id.0, own),
                s.hand.0,
                s.kind.0,
                s.duration.0
            ),
            Err(e) => format!("swing_animation <{e}>"),
        },
        cb::SET_CAMERA => match decode_exact::<SetCamera>(body) {
            Ok(s) => format!("set_camera {}", norm_id(s.camera_id.0, own)),
            Err(e) => format!("set_camera <{e}>"),
        },
        cb::PLAYER_ROTATION => match decode_exact::<PlayerRotation>(body) {
            Ok(p) => format!(
                "player_rotation {} {} {} {}",
                p.y_rot, p.relative_y, p.x_rot, p.relative_x
            ),
            Err(e) => format!("player_rotation <{e}>"),
        },
        cb::PLAYER_LOOK_AT => match decode_exact::<PlayerLookAt>(body) {
            Ok(p) => format!(
                "player_look_at {} {} {} {} {}",
                p.from_anchor.0,
                p.x,
                p.y,
                p.z,
                p.entity
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), |e| norm_id(e.entity_id.0, own))
            ),
            Err(e) => format!("player_look_at <{e}>"),
        },
        cb::SET_PASSENGERS => match decode_exact::<SetPassengers>(body) {
            Ok(s) => format!(
                "set_passengers {} [{}]",
                norm_id(s.vehicle.0, own),
                s.passengers
                    .iter()
                    .map(|id| norm_id(id.0, own))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            Err(e) => format!("set_passengers <{e}>"),
        },
        cb::LEVEL_PARTICLES => match decode_exact::<LevelParticles>(body) {
            Ok(p) => format!(
                "level_particles {:?} override {} always {} pos {} {} {} dist {} {} {} speed {} {} {} count {} rand {}",
                p.particle,
                p.override_limiter,
                p.always_show,
                p.x,
                p.y,
                p.z,
                p.x_dist,
                p.y_dist,
                p.z_dist,
                p.x_max_speed,
                p.y_max_speed,
                p.z_max_speed,
                p.count.0,
                p.randomization.0
            ),
            Err(e) => format!("level_particles <{e}>"),
        },
        cb::WAYPOINT => match decode_exact::<Waypoint>(body) {
            Ok(w) => format!(
                "waypoint {:?} {:?} style {} color {:?} data {:?}",
                w.operation,
                w.waypoint.id,
                w.waypoint.icon.style,
                w.waypoint.icon.color,
                w.waypoint.data
            ),
            Err(e) => format!("waypoint <{e}>"),
        },
        // Only sounds named by identifier are shown: that is the form `/playsound` sends. The
        // ambient and block sounds of the scene come by registry id and are drawn at random
        // times. Both servers draw the seed anew on every `/playsound`, as the official command
        // does from the level's random, so it is masked.
        cb::SOUND => match decode_exact::<Sound>(body) {
            Ok(Sound {
                sound:
                    SoundEventRef::Direct {
                        location,
                        fixed_range,
                    },
                source,
                x,
                y,
                z,
                volume,
                pitch,
                ..
            }) => format!(
                "sound {location} range {fixed_range:?} source {} at {} {} {} volume {volume} \
                 pitch {pitch} seed #",
                source.0,
                f64::from(x) / 8.0,
                f64::from(y) / 8.0,
                f64::from(z) / 8.0,
            ),
            Ok(_) => return None,
            Err(e) => format!("sound <{e}>"),
        },
        cb::STOP_SOUND => match decode_exact::<StopSound>(body) {
            Ok(s) => format!(
                "stop_sound source {:?} sound {}",
                s.source.map(|v| v.0),
                s.sound.map_or_else(|| "~".to_owned(), |id| id.to_string())
            ),
            Err(e) => format!("stop_sound <{e}>"),
        },
        cb::INITIALIZE_BORDER
        | cb::SET_BORDER_CENTER
        | cb::SET_BORDER_LERP_SIZE
        | cb::SET_BORDER_SIZE
        | cb::SET_BORDER_WARNING_DELAY
        | cb::SET_BORDER_WARNING_DISTANCE => border_line(packet.id, body),
        cb::SHOW_DIALOG => match decode_exact::<ShowDialog>(body) {
            Ok(p) => format!("show_dialog {:?}", p.dialog),
            Err(e) => format!("show_dialog <{e}>"),
        },
        cb::CLEAR_DIALOG => "clear_dialog".to_owned(),
        cb::SET_TITLE_TEXT | cb::SET_SUBTITLE_TEXT | cb::SET_ACTION_BAR_TEXT | cb::DISCONNECT => {
            let text = plank_nbt::from_network_bytes(body)
                .ok()
                .and_then(|(tag, _)| tag)
                .map_or_else(|| format!("<{}>", hex(body)), |tag| canon(&tag));
            format!("{} {text}", packet.name())
        }
        // Rain and thunder levels fade one step per tick: how many arrive depends on
        // timing, so only the other game events count.
        cb::GAME_EVENT if matches!(body.first(), Some(7 | 8)) => return None,
        cb::GAME_EVENT
        | cb::CHANGE_DIFFICULTY
        | cb::SET_DEFAULT_SPAWN_POSITION
        | cb::SET_TITLES_ANIMATION
        | cb::CLEAR_TITLES
        | cb::CHUNKS_BIOMES
        | cb::TRANSFER => format!("{} {}", packet.name(), hex(body)),
        // Only game mode updates (not the periodic latency updates).
        cb::PLAYER_INFO_UPDATE if body.first() == Some(&0x04) => {
            format!("player_info_update {}", hex(body))
        }
        cb::SET_SCORE => match decode_exact::<SetScore>(body) {
            Ok(s) => format!(
                "set_score {} {} {} display {} format {}",
                s.owner,
                s.objective,
                s.value.0,
                opt_text(s.display_name.as_ref()),
                opt_format(s.number_format.as_ref())
            ),
            Err(e) => format!("set_score <{e}>"),
        },
        cb::RESET_SCORE => match decode_exact::<ResetScore>(body) {
            Ok(s) => format!(
                "reset_score {} {}",
                s.owner,
                s.objective.as_deref().unwrap_or("~")
            ),
            Err(e) => format!("reset_score <{e}>"),
        },
        cb::SET_OBJECTIVE => match decode_exact::<SetObjective>(body) {
            Ok(s) => format!(
                "set_objective {:?} {} display {} render {:?} format {}",
                s.mode,
                s.name,
                opt_text(s.display_name.as_ref()),
                s.render_type,
                opt_format(s.number_format.as_ref())
            ),
            Err(e) => format!("set_objective <{e}>"),
        },
        cb::SET_DISPLAY_OBJECTIVE => match decode_exact::<SetDisplayObjective>(body) {
            Ok(s) => format!("set_display_objective {:?} {}", s.slot, s.objective),
            Err(e) => format!("set_display_objective <{e}>"),
        },
        cb::SET_PLAYER_TEAM => match decode_exact::<SetPlayerTeam>(body) {
            Ok(s) => {
                let params = s.parameters.as_ref().map_or_else(
                    || "~".to_owned(),
                    |p| {
                        format!(
                            "display {} ff {} see {} tag {} coll {} color {:?} prefix {} suffix {}",
                            canon(&plank_protocol::text::to_nbt(&p.display_name)),
                            p.friendly_fire,
                            p.see_friendly_invisibles,
                            p.nametag_visibility,
                            p.collision_rule,
                            p.color.map(|c| c.0),
                            canon(&plank_protocol::text::to_nbt(&p.prefix)),
                            canon(&plank_protocol::text::to_nbt(&p.suffix))
                        )
                    },
                );
                format!(
                    "set_player_team {:?} {} params {} players {:?}",
                    s.mode, s.team, params, s.players
                )
            }
            Err(e) => format!("set_player_team <{e}>"),
        },
        _ => return None,
    };
    Some(line)
}

/// A world border packet. A border that is moving when it is sent in full
/// (`initialize_border`) has a current size and a remaining time that depend on the ticks run
/// since the command: those two are masked then, the target and everything else is exact. The
/// lerp packet goes out with the command itself, so it is exact.
fn border_line(id: i32, body: &[u8]) -> String {
    fn show<T: Decode>(body: &[u8], name: &str, text: impl Fn(T) -> String) -> String {
        match decode_exact::<T>(body) {
            Ok(p) => format!("{name} {}", text(p)),
            Err(e) => format!("{name} <{e}>"),
        }
    }
    match id {
        cb::INITIALIZE_BORDER => show(body, "initialize_border", |p: InitializeBorder| {
            let (old, ticks) = if p.lerp_time.0 > 0 {
                ("~".to_owned(), "~".to_owned())
            } else {
                (p.old_size.to_string(), p.lerp_time.0.to_string())
            };
            format!(
                "center {} {} size {old} -> {} over {ticks} max {} warning {} blocks {}",
                p.center_x,
                p.center_z,
                p.new_size,
                p.absolute_max_size.0,
                p.warning_blocks.0,
                p.warning_time.0
            )
        }),
        cb::SET_BORDER_CENTER => show(body, "set_border_center", |p: SetBorderCenter| {
            format!("{} {}", p.center_x, p.center_z)
        }),
        cb::SET_BORDER_LERP_SIZE => show(body, "set_border_lerp_size", |p: SetBorderLerpSize| {
            format!("{} -> {} over {}", p.old_size, p.new_size, p.lerp_time.0)
        }),
        cb::SET_BORDER_SIZE => show(body, "set_border_size", |p: SetBorderSize| {
            p.size.to_string()
        }),
        cb::SET_BORDER_WARNING_DELAY => show(
            body,
            "set_border_warning_delay",
            |p: SetBorderWarningDelay| p.warning_delay.0.to_string(),
        ),
        _ => show(
            body,
            "set_border_warning_distance",
            |p: SetBorderWarningDistance| p.warning_blocks.0.to_string(),
        ),
    }
}

/// Whether the 16 bits after the first 48 of a UUID and the top bits after them say "random"
/// (version 4, variant 2). Offline player UUIDs are version 3 and stay.
fn is_random_uuid(value: u128) -> bool {
    (value >> 76) & 0xf == 4 && (value >> 62) & 0x3 == 2
}

/// Every random UUID of a rendered line replaced by `<uuid>`, in both forms a line shows one:
/// hyphenated, and the int array of a hover event. Entity UUIDs are drawn anew by each server;
/// UUIDs the scripts set and offline player UUIDs are not version 4 and stay.
fn mask_random_uuids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some(value) = rest
            .get(..36)
            .filter(|s| s.matches('-').count() == 4)
            .and_then(|s| uuid::Uuid::parse_str(s).ok())
            && is_random_uuid(value.as_u128())
        {
            out.push_str("<uuid>");
            rest = &rest[36..];
            continue;
        }
        if let Some((words, after)) = rest
            .strip_prefix("IntArray([")
            .and_then(|s| s.split_once("])"))
        {
            let words: Vec<i32> = words.split(", ").filter_map(|w| w.parse().ok()).collect();
            if words.len() == 4
                && is_random_uuid(words.iter().fold(0_u128, |value, word| {
                    (value << 32) | u128::from(word.cast_unsigned())
                }))
            {
                out.push_str("<uuid>");
                rest = after;
                continue;
            }
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Command trees
// ---------------------------------------------------------------------------------------------

/// The root literals of a tree: name and node index.
fn roots(tree: &Commands) -> Vec<(String, usize)> {
    let root = &tree.nodes[usize::try_from(tree.root_index.0).unwrap()];
    root.children
        .iter()
        .filter_map(|&c| {
            let index = usize::try_from(c).unwrap();
            match &tree.nodes[index].kind {
                CommandNodeKind::Literal { name } => Some((name.clone(), index)),
                _ => None,
            }
        })
        .collect()
}

/// The vanilla commands of a tree as `name -> node`. On Paper a vanilla command is one with a
/// `minecraft:` copy, and the copy is used (the plain name may be Bukkit's, like `help`).
fn vanilla_roots(kind: Kind, tree: &Commands) -> BTreeMap<String, usize> {
    let all = roots(tree);
    match kind {
        Kind::Plank => {
            let map: BTreeMap<String, usize> = all.into_iter().collect();
            // A namespaced copy of a command (`plank:plank`) is the same command: keep the
            // plain name, as the Paper side keeps the `minecraft:` copy under its plain name.
            let aliases: Vec<String> = map
                .keys()
                .filter(|name| {
                    name.split_once(':')
                        .is_some_and(|(_, path)| map.contains_key(path))
                })
                .cloned()
                .collect();
            let mut map = map;
            for alias in aliases {
                map.remove(&alias);
            }
            map
        }
        Kind::Paper => all
            .iter()
            .filter_map(|(name, index)| {
                name.strip_prefix("minecraft:")
                    .map(|plain| (plain.to_owned(), *index))
            })
            .collect(),
    }
}

/// The first breadth-first path (names from the root) of every node, `minecraft:` removed
/// from the command name.
fn paths(tree: &Commands) -> Vec<Option<String>> {
    let mut out = vec![None; tree.nodes.len()];
    let root = usize::try_from(tree.root_index.0).unwrap();
    out[root] = Some(String::new());
    let mut queue = VecDeque::from([root]);
    while let Some(index) = queue.pop_front() {
        let base = out[index].clone().unwrap();
        for &child in &tree.nodes[index].children {
            let child = usize::try_from(child).unwrap();
            if out[child].is_some() {
                continue;
            }
            let name = match &tree.nodes[child].kind {
                CommandNodeKind::Literal { name } => {
                    name.strip_prefix("minecraft:").unwrap_or(name).to_owned()
                }
                CommandNodeKind::Argument { name, .. } => format!("<{name}>"),
                CommandNodeKind::Root => String::new(),
            };
            out[child] = Some(if base.is_empty() {
                name
            } else {
                format!("{base} {name}")
            });
            queue.push_back(child);
        }
    }
    out
}

/// Whether `path` is one of `skip` or under one (`"execute store"` covers
/// `"execute store result ..."`).
fn skipped(path: &str, skip: &[&str]) -> bool {
    skip.iter()
        .any(|s| path == *s || path.strip_prefix(s).is_some_and(|r| r.starts_with(' ')))
}

/// A subtree in canonical form: `name[*][!] [-> path] {children sorted}`, where `*` marks an
/// executable node, `!` a restricted one, and arguments show parser id, properties and
/// suggestion provider. Children whose first path is, or is under, one of `skip`, or has one of
/// `skip_segments` as a path segment, are left out.
fn render(
    tree: &Commands,
    index: usize,
    name: Option<&str>,
    paths: &[Option<String>],
    skip: &[&str],
    skip_segments: &[&str],
) -> String {
    let node = &tree.nodes[index];
    let mut out = match (&node.kind, name) {
        (_, Some(name)) => name.to_owned(),
        (CommandNodeKind::Literal { name }, None) => name.clone(),
        (
            CommandNodeKind::Argument {
                name,
                parser,
                suggestions,
            },
            None,
        ) => {
            let mut text = format!("<{name} {}", parser.id);
            if !parser.properties.is_empty() {
                let _ = write!(text, " {}", hex(&parser.properties));
            }
            if let Some(provider) = suggestions {
                let _ = write!(text, " ?{provider}");
            }
            text.push('>');
            text
        }
        (CommandNodeKind::Root, None) => "/".to_owned(),
    };
    if node.executable {
        out.push('*');
    }
    if node.restricted {
        out.push('!');
    }
    if let Some(target) = node.redirect {
        let target = usize::try_from(target).unwrap();
        let _ = write!(
            out,
            " -> /{}",
            paths[target].as_deref().unwrap_or("<unreachable>")
        );
    }
    let mut children: Vec<String> = node
        .children
        .iter()
        .map(|&c| usize::try_from(c).unwrap())
        .filter(|&c| {
            let path = paths[c].as_deref().unwrap_or_default();
            !skipped(path, skip)
                && !path
                    .split(' ')
                    .any(|segment| skip_segments.contains(&segment))
        })
        .map(|c| render(tree, c, None, paths, skip, skip_segments))
        .collect();
    children.sort();
    if !children.is_empty() {
        let _ = write!(out, " {{{}}}", children.join(", "));
    }
    out
}

/// The conditions of vanilla's `/execute` Plank does not have yet; both subtrees are compared
/// without them. Everything else in `/execute`, `if`/`unless score` and `matches` included, must
/// match Paper exactly.
const EXECUTE_NOT_YET: &[&str] = &["execute if function", "execute unless function"];

/// Path segments a command's comparison drops from both trees (a documented gap): `/data`'s
/// `compute` sources wait for the loot number providers (docs/known-differences.md).
const DATA_NOT_YET_SEGMENTS: &[&str] = &["compute"];

/// The comparison rows of one op level: Plank-only roots, commands Plank implements but does
/// not give at this level, and the canonical subtree of every command both have.
fn tree_rows(
    level: u8,
    paper: &Commands,
    plank: &Commands,
    plank_all: &BTreeSet<String>,
) -> Vec<Row> {
    let paper_roots = vanilla_roots(Kind::Paper, paper);
    let plank_roots = vanilla_roots(Kind::Plank, plank);
    let mut rows = Vec::new();
    let extra: Vec<&str> = plank_roots
        .keys()
        .filter(|n| !paper_roots.contains_key(*n))
        .map(String::as_str)
        .collect();
    rows.push(Row::new(
        format!("tree op{level}: roots only Plank gives"),
        String::new(),
        extra.join(" "),
    ));
    let held_back: Vec<&str> = paper_roots
        .keys()
        .filter(|n| plank_all.contains(*n) && !plank_roots.contains_key(*n))
        .map(String::as_str)
        .collect();
    rows.push(Row::new(
        format!("tree op{level}: implemented roots Plank holds back"),
        String::new(),
        held_back.join(" "),
    ));
    let not_implemented: Vec<&str> = paper_roots
        .keys()
        .filter(|n| !plank_all.contains(*n))
        .map(String::as_str)
        .collect();
    println!(
        "tree op{level}: {} vanilla roots on Paper, {} on Plank; not implemented in Plank: {}",
        paper_roots.len(),
        plank_roots.len(),
        not_implemented.join(" ")
    );
    let (paper_paths, plank_paths) = (paths(paper), paths(plank));
    for (name, &plank_index) in &plank_roots {
        let Some(&paper_index) = paper_roots.get(name) else {
            continue;
        };
        // The parts of a command another worker owns (or a documented gap) are left out of
        // Paper's subtree; everything else must match exactly.
        let (skip, skip_segments): (&[&str], &[&str]) = match name.as_str() {
            "execute" => (EXECUTE_NOT_YET, &[]),
            "data" => (&[], DATA_NOT_YET_SEGMENTS),
            _ => (&[], &[]),
        };
        rows.push(Row::new(
            format!("tree op{level}: /{name}"),
            render(
                paper,
                paper_index,
                Some(name),
                &paper_paths,
                skip,
                skip_segments,
            ),
            render(
                plank,
                plank_index,
                Some(name),
                &plank_paths,
                skip,
                skip_segments,
            ),
        ));
    }
    rows
}

// ---------------------------------------------------------------------------------------------
// Reports and comparison
// ---------------------------------------------------------------------------------------------

/// What one script observed on one server, in order.
#[derive(Debug, Default)]
struct Report {
    rows: Vec<(String, String)>,
    /// Command trees by name (`op0`, `op2`, `op4`, `deop`).
    trees: BTreeMap<String, Commands>,
}

impl Report {
    /// Adds a row; a label used before gets a ` #n` suffix (both servers run the same script,
    /// so the suffixes line up).
    fn put(&mut self, label: impl Into<String>, value: impl Into<String>) {
        let base = label.into();
        let mut label = base.clone();
        let mut n = 1;
        while self.rows.iter().any(|(l, _)| *l == label) {
            n += 1;
            label = format!("{base} #{n}");
        }
        self.rows.push((label, value.into()));
    }
}

/// One compared value.
#[derive(Debug)]
struct Row {
    label: String,
    paper: String,
    plank: String,
}

impl Row {
    fn new(label: impl Into<String>, paper: impl Into<String>, plank: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            paper: paper.into(),
            plank: plank.into(),
        }
    }
}

/// The rows of two reports, matched by label (in the order of the Paper report, then labels
/// only Plank has).
fn rows(paper: &Report, plank: &Report) -> Vec<Row> {
    let plank_map: BTreeMap<&str, &str> = plank
        .rows
        .iter()
        .map(|(l, v)| (l.as_str(), v.as_str()))
        .collect();
    let paper_map: BTreeMap<&str, &str> = paper
        .rows
        .iter()
        .map(|(l, v)| (l.as_str(), v.as_str()))
        .collect();
    let mut out: Vec<Row> = paper
        .rows
        .iter()
        .map(|(label, value)| {
            Row::new(
                label.clone(),
                value.clone(),
                plank_map.get(label.as_str()).copied().unwrap_or("<absent>"),
            )
        })
        .collect();
    out.extend(
        plank
            .rows
            .iter()
            .filter(|(l, _)| !paper_map.contains_key(l.as_str()))
            .map(|(l, v)| Row::new(l.clone(), "<absent>", v.clone())),
    );
    out
}

/// How a known difference pins one side's value.
#[derive(Debug, Clone, Copy)]
enum Expect {
    /// Exactly this value.
    Is(&'static str),
    /// A value containing this text.
    Has(&'static str),
}

impl Expect {
    fn matches(self, value: &str) -> bool {
        match self {
            Self::Is(expected) => value == expected,
            Self::Has(part) => value.contains(part),
        }
    }
}

/// A recorded difference between Paper and Plank: the row label, what each side shows and
/// why.
struct Known {
    label: &'static str,
    paper: Expect,
    plank: Expect,
    #[allow(dead_code, reason = "documentation of the difference, printed nowhere")]
    why: &'static str,
}

/// What a [`Rule`] takes out of one row before the two sides are compared.
#[derive(Debug, Clone, Copy)]
enum Filter {
    /// The order of the row's lines is random: they are compared as a sorted multiset.
    Unordered,
    /// As [`Filter::Unordered`], but Plank's order is its own, not random: its line must
    /// still hold this run of lines.
    PlankOrder(&'static str),
    /// The order of the row's `/say` lines that say this text is random: there must be
    /// `count` of them on each side, and they are compared as a sorted multiset in the places
    /// they hold. The other lines keep their order.
    SayOrder { text: &'static str, count: usize },
    /// The row's waypoint lines depend on when the test client's own movement packets arrive.
    NoWaypoints,
    /// One line per side is a known difference: the line of each side that contains all of
    /// its texts. Both sides must have exactly one, and the two must differ.
    Line {
        paper: &'static [&'static str],
        plank: &'static [&'static str],
    },
    /// The arguments of the message with this translation key are a random draw.
    ArgsOf(&'static str),
    /// An open difference: lines only Paper sends, each named by its texts (exactly one line
    /// must hold all of them). The rest is compared, as a multiset when `unordered`.
    PaperOnly {
        lines: &'static [&'static [&'static str]],
        unordered: bool,
    },
    /// An open difference inside a line: each side holds its text exactly once, and Plank's
    /// is read as Paper's. Everything around it is compared.
    Fragment {
        paper: &'static str,
        plank: &'static str,
    },
    /// The answer of a `/fetchprofile` lookup by `name` or `id`: the session service stamps
    /// each profile with the time it answered and signs it anew, so those two are masked
    /// ([`mask_answer_time`]). When only Paper's lookup failed, the service refused Paper:
    /// Plank's answer then has to be the signed profile of `id` ([`is_signed_profile`]).
    /// When only Plank's failed, the same holds the other way round, but only if Plank's
    /// log says that the service refused it ([`plank_was_refused`]).
    Lookup {
        kind: &'static str,
        id: &'static str,
        plank_refused: bool,
    },
}

/// A narrow exception for one row: the rest of it is compared exactly.
struct Rule {
    label: &'static str,
    filter: Filter,
    #[allow(dead_code, reason = "documentation of the exception, printed nowhere")]
    why: &'static str,
}

/// The lines of a row's value (`-` is the empty row).
fn split_lines(value: &str) -> Vec<String> {
    if value == "-" {
        Vec::new()
    } else {
        value.split(" | ").map(str::to_owned).collect()
    }
}

/// Lines back as a row's value.
fn join_lines(lines: &[String]) -> String {
    if lines.is_empty() {
        "-".to_owned()
    } else {
        lines.join(" | ")
    }
}

/// Removes the one line containing every text of `parts`, or says why it cannot.
fn take_line(lines: &mut Vec<String>, parts: &[&str]) -> Result<String, String> {
    let found: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| parts.iter().all(|part| line.contains(part)))
        .map(|(i, _)| i)
        .collect();
    match found[..] {
        [index] => Ok(lines.remove(index)),
        _ => Err(format!("{} lines contain {parts:?}", found.len())),
    }
}

/// Sorts, in the places they hold, the `count` `/say` lines that say `text`.
fn sort_says(lines: &mut [String], text: &str, count: usize) -> Result<(), String> {
    let said = format!("content: Text({text:?})");
    let at: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].starts_with("disguised_chat ") && lines[i].contains(&said))
        .collect();
    if at.len() != count {
        return Err(format!("{} lines say {text:?}, not {count}", at.len()));
    }
    let mut says: Vec<String> = at.iter().map(|&i| lines[i].clone()).collect();
    says.sort();
    for (i, say) in at.into_iter().zip(says) {
        lines[i] = say;
    }
    Ok(())
}

/// One line with what differs between two answers of the session service taken out: in a
/// base64 textures document the number of its `timestamp`, and the bytes of a `signature`
/// (which stays visible as present or absent). Every other character is kept, wherever the
/// message repeats the profile.
fn mask_answer_time(line: &str) -> String {
    let is_base64 = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=');
    let mut out = String::with_capacity(line.len());
    let mut after_signature = false;
    let mut rest = line;
    while let Some(first) = rest.chars().next() {
        if is_base64(first) {
            let end = rest.find(|c| !is_base64(c)).unwrap_or(rest.len());
            let (run, tail) = rest.split_at(end);
            if after_signature {
                out.push('#');
            } else if let Some(document) = unstamped_document(run) {
                write!(out, "base64({document:?})").unwrap();
            } else {
                out.push_str(run);
            }
            after_signature = run == "signature";
            rest = tail;
        } else {
            // Only what stands between a key and its quoted value.
            after_signature &= matches!(first, ':' | ' ' | '"' | '\'' | '\\');
            out.push(first);
            rest = &rest[first.len_utf8()..];
        }
    }
    out
}

/// The JSON document behind `run` with the number of its `timestamp` written as `#`, when
/// `run` is base64 of a JSON object that has one.
fn unstamped_document(run: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(run).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let document: serde_json::Value = serde_json::from_str(&text).ok()?;
    document.get("timestamp")?.as_u64()?;
    let key = "\"timestamp\"";
    let after_key = text.find(key)? + key.len();
    let start = after_key + text[after_key..].find(|c: char| c.is_ascii_digit())?;
    let end = start + text[start..].find(|c: char| !c.is_ascii_digit())?;
    Some(format!("{}#{}", &text[..start], &text[end..]))
}

/// Whether `line` holds a textures document of the profile `id` and every textures property
/// in it is signed.
fn is_signed_profile(line: &str, id: &str) -> bool {
    let is_base64 = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=');
    let runs: Vec<&str> = line
        .split(|c| !is_base64(c))
        .filter(|run| !run.is_empty())
        .collect();
    let documents = runs
        .iter()
        .filter_map(|run| unstamped_document(run))
        .collect::<Vec<_>>();
    let signatures = runs
        .windows(2)
        .filter(|pair| pair[0] == "signature" && pair[1] != "value")
        .count();
    !documents.is_empty()
        && signatures == documents.len()
        && documents.iter().all(|document| {
            serde_json::from_str::<serde_json::Value>(&document.replacen('#', "0", 1))
                .is_ok_and(|document| document["profileId"] == id)
        })
}

/// [`Filter::Lookup`] on the two sides' lines; prints whether the answers were compared.
fn compare_lookup(
    kind: &str,
    id: &str,
    plank_refused: bool,
    paper: &mut Vec<String>,
    plank: &mut Vec<String>,
) {
    let success = format!("translate: \"commands.fetchprofile.{kind}.success\"");
    let failure = format!("translate: \"commands.fetchprofile.{kind}.failure\"");
    let count = |lines: &[String], key: &str| lines.iter().filter(|l| l.contains(key)).count();
    let outcome = |lines: &[String]| (count(lines, &success), count(lines, &failure));
    let outcomes = (outcome(paper), outcome(plank));
    let expected_profile = plank
        .iter()
        .any(|line| line.contains(&success) && is_signed_profile(line, id));
    if outcomes == ((0, 1), (1, 0)) && expected_profile {
        paper.retain(|line| !line.contains(&failure));
        plank.retain(|line| !line.contains(&success));
        println!(
            "fetchprofile {kind}: NOT COMPARED, Mojang's service refused Paper; Plank has the signed profile"
        );
    } else if plank_refused
        && outcomes == ((1, 0), (0, 1))
        && paper
            .iter()
            .any(|line| line.contains(&success) && is_signed_profile(line, id))
    {
        paper.retain(|line| !line.contains(&success));
        plank.retain(|line| !line.contains(&failure));
        println!(
            "fetchprofile {kind}: NOT COMPARED, Mojang's service refused Plank (see its log); Paper has the signed profile"
        );
    } else if outcomes == ((1, 0), (1, 0)) {
        println!("fetchprofile {kind}: both lookups succeeded, the profiles are compared");
    } else {
        println!("fetchprofile {kind}: (success, failure) lines of Paper and Plank {outcomes:?}");
    }
    for line in paper.iter_mut().chain(plank.iter_mut()) {
        *line = mask_answer_time(line);
    }
}

/// Applies `filter` to the two sides of a row.
fn apply(filter: Filter, paper: &str, plank: &str) -> Result<(String, String), String> {
    let mut paper = split_lines(paper);
    let mut plank = split_lines(plank);
    match filter {
        Filter::PlankOrder(run) => {
            if !join_lines(&plank).contains(run) {
                return Err(format!("Plank: the lines are not in the order {run:?}"));
            }
            paper.sort();
            plank.sort();
        }
        Filter::Unordered => {
            paper.sort();
            plank.sort();
        }
        Filter::SayOrder { text, count } => {
            sort_says(&mut paper, text, count).map_err(|e| format!("Paper: {e}"))?;
            sort_says(&mut plank, text, count).map_err(|e| format!("Plank: {e}"))?;
        }
        Filter::NoWaypoints => {
            paper.retain(|line| !line.starts_with("waypoint "));
            plank.retain(|line| !line.starts_with("waypoint "));
        }
        Filter::Line {
            paper: in_paper,
            plank: in_plank,
        } => {
            let a = take_line(&mut paper, in_paper).map_err(|e| format!("Paper: {e}"))?;
            let b = take_line(&mut plank, in_plank).map_err(|e| format!("Plank: {e}"))?;
            if a == b {
                return Err(format!("pin no longer needed: both show {a}"));
            }
        }
        Filter::PaperOnly { lines, unordered } => {
            for parts in lines {
                take_line(&mut paper, parts)
                    .map_err(|e| format!("pin no longer needed or changed, Paper: {e}"))?;
            }
            if unordered {
                paper.sort();
                plank.sort();
            }
        }
        Filter::Fragment {
            paper: in_paper,
            plank: in_plank,
        } => {
            let joined = join_lines(&plank);
            let (a, b) = (
                join_lines(&paper).matches(in_paper).count(),
                joined.matches(in_plank).count(),
            );
            if (a, b) != (1, 1) {
                return Err(format!(
                    "pin no longer needed or changed: Paper holds {in_paper:?} {a} times, \
                     Plank {in_plank:?} {b} times"
                ));
            }
            plank = split_lines(&joined.replacen(in_plank, in_paper, 1));
        }
        Filter::Lookup {
            kind,
            id,
            plank_refused,
        } => compare_lookup(kind, id, plank_refused, &mut paper, &mut plank),
        Filter::ArgsOf(key) => {
            for line in paper.iter_mut().chain(plank.iter_mut()) {
                if line.contains(key)
                    && let Some(at) = line.find("with: [")
                {
                    line.truncate(at);
                    line.push_str("with: #");
                }
            }
        }
    }
    Ok((join_lines(&paper), join_lines(&plank)))
}

/// Everything that is wrong: an unpinned row must be equal on both sides (after its
/// [`Rule`]), a row listed in `known` must show the pinned value on each side and must still
/// differ, and every pin and rule must have its row.
fn problems(rows: &[Row], known: &[Known], rules: &[Rule]) -> Vec<String> {
    let mut failures = Vec::new();
    let mut used = BTreeSet::new();
    for row in rows {
        let (mut paper, mut plank) = (row.paper.clone(), row.plank.clone());
        if let Some(rule) = rules.iter().find(|r| r.label == row.label) {
            used.insert(rule.label);
            match apply(rule.filter, &paper, &plank) {
                Ok(filtered) => (paper, plank) = filtered,
                Err(e) => failures.push(format!(
                    "RULE FAILED {}: {e}\n  Paper: {}\n  Plank: {}",
                    row.label, row.paper, row.plank
                )),
            }
        }
        match known.iter().find(|k| k.label == row.label) {
            Some(k) => {
                used.insert(k.label);
                if paper == plank {
                    failures.push(format!(
                        "pin no longer needed {}: both show {paper}",
                        row.label
                    ));
                } else if !(k.paper.matches(&paper) && k.plank.matches(&plank)) {
                    failures.push(format!(
                        "KNOWN DIFFERENCE CHANGED {}\n  Paper: {paper}\n  Plank: {plank}",
                        row.label
                    ));
                }
            }
            None if paper == plank => {}
            None => failures.push(format!(
                "DIFFERENT {}\n  Paper: {paper}\n  Plank: {plank}",
                row.label
            )),
        }
    }
    for label in known
        .iter()
        .map(|k| k.label)
        .chain(rules.iter().map(|r| r.label))
    {
        if !used.contains(label) {
            failures.push(format!("KNOWN DIFFERENCE WITHOUT A ROW {label}"));
        }
    }
    failures
}

/// Compares the rows ([`problems`]). Every failure is collected before panicking.
fn compare(test: &str, rows: &[Row], known: &[Known], rules: &[Rule]) {
    let failures = problems(rows, known, rules);
    println!("{test}: {} rows compared", rows.len());
    assert!(
        failures.is_empty(),
        "{test}: {} problems\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// Lines that land in whichever row is open when the server gets to them: swings, waypoint
/// changes, and the death and advancement messages of mobs.
fn is_late_line(line: &str) -> bool {
    line.starts_with("swing_animation ")
        || line.starts_with("waypoint ")
        || (line.starts_with("system")
            && (line.contains("translate: \"death.") || line.contains("chat.type.advancement")))
}

/// Takes the [`is_late_line`] lines out of the listed rows and adds one row per player with
/// all of them as a sorted multiset: which of the listed rows gets such a line is timing, how
/// many there are and what they say is not.
fn gather_late_lines(report: &mut Report, labels: &[&str], players: &[&str]) {
    let mut late: Vec<Vec<String>> = vec![Vec::new(); players.len()];
    for (label, value) in &mut report.rows {
        if !labels.contains(&label.as_str()) {
            continue;
        }
        let Some(player) = players.iter().position(|name| {
            label
                .rsplit_once(" @")
                .is_some_and(|(_, tail)| tail.split(' ').next() == Some(name))
        }) else {
            continue;
        };
        let (taken, kept): (Vec<String>, Vec<String>) = split_lines(value)
            .into_iter()
            .partition(|line| is_late_line(line));
        late[player].extend(taken);
        *value = join_lines(&kept);
    }
    for (name, mut lines) in players.iter().zip(late) {
        lines.sort();
        report.put(format!("late lines @{name}"), join_lines(&lines));
    }
}

// ---------------------------------------------------------------------------------------------
// Players and steps
// ---------------------------------------------------------------------------------------------

struct Player {
    name: &'static str,
    session: Option<Session>,
    /// Still connected (a kicked player's session is kept for its trace).
    online: bool,
}

impl Player {
    /// Reads the session (when online) until no [`is_signal`] packet arrived for [`QUIET`]; a
    /// kick marks the player offline.
    async fn settle(&mut self) {
        if !self.online {
            return;
        }
        let session = self.session.as_mut().unwrap();
        let own = session.trace().own_entity_id();
        let settled = session
            .pump_until_signal_quiet(QUIET, MAX, &mut |p| is_signal(p, own))
            .await;
        if let Err(e) = settled {
            assert!(
                e.downcast_ref::<Kicked>().is_some(),
                "{} lost its connection: {e:#}",
                self.name
            );
            self.online = false;
        }
    }
}

/// Settles every player at the same time (each one ends on its own quiet).
async fn settle_all(players: &mut [Player]) {
    if let Some((first, rest)) = players.split_first_mut() {
        tokio::join!(first.settle(), Box::pin(settle_all(rest)));
    }
}

/// The players of a script, the RCON connection and the report.
struct Script<'a> {
    server: &'a Server,
    rcon: Rcon,
    players: Vec<Player>,
    report: Report,
    /// The version the clients join with.
    version: GameVersion,
}

impl<'a> Script<'a> {
    fn new(server: &'a Server, names: &[&'static str]) -> Self {
        Self {
            server,
            rcon: server.connect(),
            players: names
                .iter()
                .map(|&name| Player {
                    name,
                    session: None,
                    online: false,
                })
                .collect(),
            report: Report::default(),
            version: GameVersion::V26_3,
        }
    }

    fn index(&self, name: &str) -> usize {
        self.players.iter().position(|p| p.name == name).unwrap()
    }

    fn session(&mut self, name: &str) -> &mut Session {
        let index = self.index(name);
        self.players[index].session.as_mut().unwrap()
    }

    /// Drains every online session until quiet (all at once); a kick marks the player
    /// offline.
    async fn settle(&mut self) {
        settle_all(&mut self.players).await;
    }

    fn marks(&self) -> Vec<Option<usize>> {
        self.players
            .iter()
            .map(|p| p.online.then(|| p.session.as_ref().unwrap().mark()))
            .collect()
    }

    /// Records what each player that was online at `marks` received since.
    fn record(&mut self, label: &str, marks: &[Option<usize>], mask: bool) {
        for (player, mark) in self.players.iter().zip(marks) {
            let Some(mark) = mark else { continue };
            let lines = events(player.session.as_ref().unwrap().trace(), *mark);
            let value = mask_random_uuids(&join_lines(&lines));
            let value = if mask { mask_digits(&value) } else { value };
            self.report.put(format!("{label} @{}", player.name), value);
        }
    }

    /// `name` runs `command` (unsigned `chat_command`); records what everyone received.
    async fn run(&mut self, name: &str, command: &str) {
        self.run_masked(name, command, false).await;
    }

    async fn run_masked(&mut self, name: &str, command: &str, mask: bool) {
        let input = self.server.input(command);
        let marks = self.marks();
        self.session(name).send_command(&input).await.unwrap();
        self.settle().await;
        self.record(&format!("{name}: /{command}"), &marks, mask);
    }

    /// [`Script::run`] for a `/fetchprofile` lookup by `kind`: the answer waits for Mojang's
    /// service, so it is awaited before settling and stays in its own row.
    async fn run_lookup(&mut self, name: &str, kind: &str, command: &str) {
        let input = self.server.input(command);
        let marks = self.marks();
        let index = self.index(name);
        let mark = marks[index].unwrap();
        let answer = format!("commands.fetchprofile.{kind}.");
        self.session(name).send_command(&input).await.unwrap();
        // A missing answer is left to the row's comparison.
        self.session(name)
            .pump_until(LOOKUP_WAIT, &mut |trace| {
                trace
                    .packets
                    .iter()
                    .skip(mark)
                    .any(|packet| line(packet, None, &[]).is_some_and(|l| l.contains(&answer)))
            })
            .await
            .unwrap();
        self.settle().await;
        self.record(&format!("{name}: /{command}"), &marks, false);
    }

    /// [`Script::run`] for a command that stops the rain: the stop event comes only when
    /// the rain level has fallen far enough, so it is awaited before settling and stays in
    /// its own row. Only the stop event ends the wait: the start of the rain may still be
    /// on its way from an earlier command.
    async fn run_until_rain_stops(&mut self, name: &str, command: &str) {
        let input = self.server.input(command);
        let marks = self.marks();
        let mark = marks[self.index(name)].unwrap();
        self.session(name).send_command(&input).await.unwrap();
        let stopped = self
            .session(name)
            .pump_until(WEATHER_WAIT, &mut |trace| {
                trace.packets.iter().skip(mark).any(|packet| {
                    packet.state == State::Play
                        && packet.id == cb::GAME_EVENT
                        && packet.body.first() == Some(&game_event::STOP_RAINING)
                })
            })
            .await
            .unwrap();
        assert!(
            stopped,
            "{name}: /{command}: no rain stop event in {WEATHER_WAIT:?}"
        );
        self.settle().await;
        self.record(&format!("{name}: /{command}"), &marks, false);
    }

    /// The entity id the session of `name` last saw spawn with `uuid`.
    fn entity_id_by_uuid(&mut self, name: &str, uuid: uuid::Uuid) -> i32 {
        let trace = self.session(name).trace().clone();
        trace
            .play_since_name(0, "minecraft:add_entity")
            .filter_map(|packet| decode_exact::<AddEntity>(&packet.body).ok())
            .filter(|entity| entity.uuid == uuid)
            .last()
            .unwrap_or_else(|| panic!("{name} never saw entity {uuid} spawn"))
            .entity_id
            .0
    }

    /// `setup` runs quietly (RCON), then `name` uses its main hand on the
    /// entity with `uuid` (one synthetic interact packet, optionally with the
    /// secondary-action key held); records what everyone received from the
    /// interact on, like a command row. The setup's packets are settled
    /// before the marks: the interact is one step after the setup, never in
    /// its tick (the servers would otherwise bundle the two, and a boarding
    /// cooldown is tick-counted, not wall-counted).
    async fn interact_after(&mut self, name: &str, setup: &str, uuid: uuid::Uuid, secondary: bool) {
        let entity_id = self.entity_id_by_uuid(name, uuid);
        self.quietly(setup);
        self.settle().await;
        let marks = self.marks();
        self.session(name)
            .send(&Interact {
                entity_id: VarInt(entity_id),
                hand: InteractionHand::MainHand,
                location: LpVec3(plank_types::Vec3::new(0.0, 0.5, 0.0)),
                using_secondary_action: secondary,
            })
            .await
            .unwrap();
        self.settle().await;
        let label = if secondary {
            format!("{name}: interact sneak {uuid}")
        } else {
            format!("{name}: interact {uuid}")
        };
        self.record(&label, &marks, false);
    }

    /// Runs `command` through RCON; records the answer and what every player received.
    async fn rcon(&mut self, command: &str) -> String {
        self.rcon_masked(command, false).await
    }

    async fn rcon_masked(&mut self, command: &str, mask: bool) -> String {
        let input = self.server.input(command);
        let marks = self.marks();
        let answer = self.rcon.command(&input).unwrap();
        self.settle().await;
        let label = format!("rcon: {command}");
        let shown = if mask {
            mask_digits(&answer)
        } else {
            answer.clone()
        };
        self.report.put(format!("{label} answer"), shown);
        self.record(&label, &marks, mask);
        answer
    }

    /// [`Script::rcon`] for a command that removes a player: waits for the leave message to
    /// reach `watcher` before settling, so it cannot slip past the row on a loaded host.
    async fn rcon_leave(&mut self, command: &str, watcher: &str) {
        let input = self.server.input(command);
        let marks = self.marks();
        let answer = self.rcon.command(&input).unwrap();
        let index = self.index(watcher);
        let mark = marks[index].unwrap();
        // A missing message is left to the row's comparison.
        self.session(watcher)
            .pump_until(MAX + MAX, &mut |trace| {
                trace.packets.iter().skip(mark).any(|packet| {
                    line(packet, None, &[]).is_some_and(|l| l.contains("multiplayer.player.left"))
                })
            })
            .await
            .unwrap();
        self.settle().await;
        let label = format!("rcon: {command}");
        self.report.put(format!("{label} answer"), answer);
        self.record(&label, &marks, false);
    }

    /// Runs `command` through RCON without recording anything (setup).
    fn quietly(&mut self, command: &str) -> String {
        self.rcon.command(command).unwrap()
    }

    /// `name` joins: records the permission level, or the refusal.
    async fn join(&mut self, name: &str) {
        let index = self.index(name);
        let addr = self.server.addr();
        let login = LoginOptions::for_version(addr, self.version);
        let result = Session::join_with_login(addr, name, KnownPacks::Echo, &login).await;
        let label = format!("join {name}");
        match result {
            Ok(mut session) => {
                session.wait_ready().await.unwrap();
                self.players[index].session = Some(session);
                self.players[index].online = true;
                self.settle().await;
                let level = self.players[index]
                    .session
                    .as_ref()
                    .unwrap()
                    .trace()
                    .permission_level()
                    .unwrap();
                self.report
                    .put(label, format!("joined, permission level {level:?}"));
            }
            Err(e) => {
                let kicked = e
                    .downcast_ref::<Kicked>()
                    .unwrap_or_else(|| panic!("{name} could not join: {e:#}"));
                self.report
                    .put(label, format!("refused {}", refusal_text(kicked)));
                self.settle().await;
            }
        }
    }

    /// `name` quits cleanly.
    async fn quit(&mut self, name: &str) {
        self.leave(name).await;
        self.settle().await;
    }

    /// [`Script::quit`] that first waits for the leave message to reach `watcher`, so it
    /// cannot slip into the next row.
    async fn quit_seen(&mut self, name: &str, watcher: &str) {
        let mark = self.session(watcher).mark();
        self.leave(name).await;
        let seen = self
            .session(watcher)
            .pump_until(MAX + MAX, &mut |trace| {
                trace.packets.iter().skip(mark).any(|packet| {
                    line(packet, None, &[]).is_some_and(|l| l.contains("multiplayer.player.left"))
                })
            })
            .await
            .unwrap();
        assert!(seen, "{watcher} got no leave message after {name} quit");
        self.settle().await;
    }

    /// Closes the connection of `name`, when it is online.
    async fn leave(&mut self, name: &str) {
        let index = self.index(name);
        let player = &mut self.players[index];
        if let (Some(session), true) = (player.session.take(), player.online) {
            session.disconnect().await.unwrap();
        }
        player.online = false;
    }

    /// Requests suggestions for `text` as `name`; records the answer (or its absence).
    async fn suggest(&mut self, name: &str, text: &str) {
        let answer = self
            .session(name)
            .suggest(text, SUGGEST_WAIT)
            .await
            .unwrap();
        let value = match answer {
            None => "no answer".to_owned(),
            Some(answer) => format!(
                "start {} length {}: {}",
                answer.start.0,
                answer.length.0,
                answer
                    .suggestions
                    .iter()
                    .map(|s| match &s.tooltip {
                        Some(tooltip) => format!("{} ({tooltip:?})", s.text),
                        None => s.text.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        };
        self.report.put(format!("{name}: suggest {text:?}"), value);
        self.settle().await;
    }

    /// Stores the last tree `name` received under `key`.
    fn keep_tree(&mut self, name: &str, key: &str) {
        let tree = self.session(name).trace().last_commands().unwrap().unwrap();
        self.report.trees.insert(key.to_owned(), tree);
    }

    async fn finish(mut self) -> Report {
        let names: Vec<&'static str> = self.players.iter().map(|p| p.name).collect();
        for name in names {
            self.quit(name).await;
        }
        self.report
    }
}

// ---------------------------------------------------------------------------------------------
// Test 1: trees, feedback, errors, selectors, suggestions, broadcasts, /tick, RCON, kicks
// ---------------------------------------------------------------------------------------------

/// `ops.json` with Bravo at level 2.
fn bravo_level_2() -> String {
    serde_json::to_string_pretty(&serde_json::json!([{
        "uuid": offline_uuid("Bravo").to_string(),
        "name": "Bravo",
        "level": 2,
        "bypassesPlayerLimit": false,
    }]))
    .unwrap()
}

async fn feedback_script(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha", "Bravo"]);

    // Level 0 and level 2 trees.
    s.join("Alpha").await;
    s.keep_tree("Alpha", "op0");
    s.join("Bravo").await;
    s.keep_tree("Bravo", "op2");
    let types = chat_types(s.session("Alpha").trace()).join(" ");
    s.report.put("chat_type registry", types);

    // A player without permissions.
    for command in [
        "foo",
        "kick Bravo",
        "gamemode creative",
        "msg @a hi",
        "msg Bravo hi",
        "tell Bravo psst",
        "me waves",
        "list",
        "help msg",
    ] {
        s.run("Alpha", command).await;
    }
    s.suggest("Alpha", "/msg ").await;
    s.suggest("Alpha", "/gamemode ").await;

    // A level-2 operator: Paper gives it every vanilla command.
    s.run("Bravo", "deop NeverJoined").await;
    s.run("Bravo", "gamemode creative").await;
    s.run("Bravo", "gamemode survival").await;

    // `op` while online: entity event, tree, broadcast to the other operator.
    s.rcon("op Alpha").await;
    s.keep_tree("Alpha", "op4");

    // Game mode feedback and the operator broadcast.
    for command in [
        "gamemode creative",
        "gamemode creative",
        "gamemode survival",
        "gamemode adventure Bravo",
        "gamemode survival @a",
        "gamemode creative @a[name=Bravo]",
        "gamemode survival @e[type=player]",
        "gamemode creative @p",
        "gamemode survival @s",
        "gamemode adventure @r[name=Alpha]",
        "gamemode survival @a[gamemode=adventure]",
        "gamemode survival @a[limit=1,sort=furthest]",
        "gamemode survival @e[type=!player]",
    ] {
        s.run("Alpha", command).await;
    }

    // Parse errors.
    for command in [
        "gamemode",
        "gamemode bogus",
        "tp ~ ~ ~ extra",
        "gamemode creative Alpha extra_word_here",
        "gamemode survival @x",
        "gamemode survival @",
        "gamemode survival @a[",
        "gamemode survival @a[foo=1]",
        "gamemode survival @a[limit=0]",
        "gamemode survival @a[sort=bad]",
        "gamemode survival @s[limit=1]",
        "gamemode survival Nobody",
        "weather rain 1x",
        "tellraw @a {bad",
        "tp 1 2",
    ] {
        s.run("Alpha", command).await;
    }

    // Teleports (absolute positions only: spawn points differ), onto the flat ground so
    // nobody is kicked for floating.
    for command in [
        "tp 10 -60 10",
        "tp 10.0 -60 10.0",
        "tp Bravo Alpha",
        "tp @a 0 -60 0",
        "teleport Bravo 5 -60 5 90 0",
    ] {
        s.run("Alpha", command).await;
    }

    // `/execute`: `as`, `at`, `positioned`, `rotated`, `in` and `run`, errors, and the results
    // of forks. Teleports stay on the overworld ground. (Paper's throwaway world has no nether,
    // Plank's reference world has one, so no row runs a command in another level.)
    for command in [
        "execute run say run",
        "execute as Bravo run gamemode adventure",
        "execute as @a run gamemode survival @s",
        "execute as Bravo at @s run tp @s ~ ~ ~",
        "execute at Bravo run tp Alpha ~ ~ ~",
        "execute positioned 3 -60 3 run tp Bravo ~ ~ ~",
        "execute positioned as Alpha run tp Bravo ~ ~ ~",
        "execute rotated 90 0 run tp Bravo ~ ~ ~",
        "execute rotated as Alpha run tp Bravo ~ ~ ~",
        "execute in minecraft:overworld run tp Bravo 5 -60 5",
        "execute as Bravo at @s in minecraft:overworld positioned 0 -60 0 run tp @s ~ ~ ~",
        "execute as @e[type=minecraft:cow] run say none",
        "execute in minecraft:nowhere run say hi",
        "execute as Nobody run say hi",
        "execute",
        "execute as",
        "execute as Bravo",
        "execute foo",
        "execute in minecraft:overworld run foo",
    ] {
        s.run("Alpha", command).await;
    }
    s.run("Bravo", "execute as Alpha run say ok").await;

    // Command limits: the fork limit counts the sources one stage produced (reaching it is
    // already an error, and a forked stage reports nothing), the sequence length counts
    // every stage and every command of a chain. Feedback is off while the count is read
    // through RCON, so only the bare success line of each executed command is recorded (no
    // entity names or UUIDs), one per command that ran.
    s.run("Alpha", "gamerule send_command_feedback false").await;
    for command in [
        "summon minecraft:cow 0 -60 0 {Tags:[\"limit_cow\"]}",
        "summon minecraft:cow 1 -60 1 {Tags:[\"limit_cow\"]}",
        "summon minecraft:cow 2 -60 2 {Tags:[\"limit_cow\"]}",
        "summon minecraft:cow 3 -60 3 {Tags:[\"limit_cow\"]}",
        "summon minecraft:cow 4 -60 4 {Tags:[\"limit_cow\"]}",
    ] {
        s.quietly(command);
    }
    for command in [
        "gamerule max_command_forks 3",
        "execute as @e[type=minecraft:cow,tag=limit_cow] run setblock 12 -60 12 minecraft:stone",
        "gamerule max_command_forks 6",
        "execute as @e[type=minecraft:cow,tag=limit_cow] run setblock 12 -60 12 minecraft:stone",
        "gamerule max_command_forks 65536",
        "gamerule max_command_sequence_length 2",
        "execute as @e[type=minecraft:cow,tag=limit_cow] run setblock 12 -60 12 minecraft:stone",
        "gamerule max_command_sequence_length 3",
        "execute as @e[type=minecraft:cow,tag=limit_cow] run setblock 12 -60 12 minecraft:stone",
        "gamerule max_command_sequence_length 65536",
    ] {
        s.rcon(command).await;
    }
    s.quietly("kill @e[type=minecraft:cow,tag=limit_cow]");
    s.run("Alpha", "gamerule send_command_feedback true").await;

    // World commands.
    for command in [
        "time set day",
        "time set 1000",
        "weather rain 1d",
        "weather thunder",
        "weather clear",
        "difficulty",
        "difficulty hard",
        "difficulty hard",
        "difficulty easy",
        "gamerule keep_inventory",
        "gamerule keep_inventory true",
        "gamerule keep_inventory false",
        "gamerule nosuch true",
        "seed",
        "setworldspawn 1 64 2",
        "defaultgamemode adventure",
        "defaultgamemode survival",
        "worldborder get",
        "worldborder set 100",
        "worldborder center 10 -5",
        "worldborder add 20 100",
        "worldborder warning distance 12",
        "worldborder warning time 200",
        "worldborder damage amount 0.5",
        "worldborder damage buffer 2",
        "forceload add 0 0",
        "forceload query 0 0",
        "forceload add 0 0",
        "forceload query",
        "forceload remove 0 0",
        "forceload query 0 0",
    ] {
        if command == "weather clear" {
            s.run_until_rain_stops("Alpha", command).await;
        } else {
            s.run("Alpha", command).await;
        }
    }
    // The clock runs between commands, so the totals are masked.
    for command in [
        "time add 100",
        "time query daytime",
        "time query gametime",
        "time query day",
    ] {
        s.run_masked("Alpha", command, true).await;
    }

    // `/item`: player slots, a container block and inline item modifiers.
    for command in [
        "item replace entity @s weapon.mainhand with minecraft:diamond",
        "item replace entity @s weapon.mainhand with minecraft:diamond 5",
        "item replace entity @s hotbar.0 with minecraft:stick 3",
        "item modify entity @s weapon.mainhand {type:\"minecraft:set_count\",count:7}",
        "item replace entity @s hotbar.1 from entity @s hotbar.0",
        "setblock 5 -60 5 chest",
        "item replace block 5 -60 5 container.0 with minecraft:stone 7",
        "item modify block 5 -60 5 container.0 {type:\"minecraft:set_count\",count:2}",
        "data get block 5 -60 5",
        "item replace entity @s container.99 with minecraft:stone",
        "item replace block 5 -60 5 container.99 with minecraft:stone",
        "item modify entity @s weapon.mainhand {type:\"minecraft:nope\"}",
    ] {
        s.run("Alpha", command).await;
    }

    // `/place feature`: the end platform writes a fixed set of blocks, so the block updates
    // of both servers compare.
    s.run("Alpha", "place feature minecraft:end_platform 0 -60 0")
        .await;

    // `/data`, `/clone`, `/item` and `/place feature`: the feedback, the inventory packets and
    // the placed blocks (the end platform is deterministic).
    for command in [
        "setblock 6 -60 6 stone",
        "setblock 7 -60 6 stone",
        "clone 6 -60 6 7 -60 6 6 -59 6",
        "data get entity @s Pos",
        "item replace entity @s weapon.mainhand with minecraft:diamond",
        "item replace entity @s weapon.mainhand with minecraft:diamond 5",
        "item replace entity @s hotbar.0 with minecraft:stick 3",
        "item modify entity @s weapon.mainhand {type:\"minecraft:set_count\",count:7}",
        "item replace entity @s hotbar.1 from entity @s hotbar.0",
        "setblock 5 -60 5 chest",
        "item replace block 5 -60 5 container.0 with minecraft:stone 7",
        "item modify block 5 -60 5 container.0 {type:\"minecraft:set_count\",count:2}",
        "data get block 5 -60 5",
        "item replace entity @s container.99 with minecraft:stone",
        "item replace block 5 -60 5 container.99 with minecraft:stone",
        "item modify entity @s weapon.mainhand {type:\"minecraft:nope\"}",
        "place feature minecraft:end_platform 4 -60 4",
        "place template minecraft:igloo/bottom 5 -60 5",
        "place structure minecraft:village_plains 5 -60 5",
        "place jigsaw minecraft:village/plains/town_centers minecraft:bottom 2 5 -60 5",
    ] {
        s.run("Alpha", command).await;
    }

    // Players and chat.
    for command in [
        "say hello @a",
        "me waves",
        "msg Bravo hi",
        "tellraw @a \"hi\"",
        "tellraw @a {\"text\":\"red\",\"color\":\"red\"}",
        "tellraw Bravo [{\"selector\":\"@a\"}]",
        "title Bravo title \"Hi\"",
        "title Bravo subtitle {\"text\":\"sub\"}",
        "title Bravo actionbar \"bar\"",
        "title Bravo times 10 20 30",
        "title Bravo clear",
        "title Bravo reset",
        "list",
        "list uuids",
        "help kick",
        "help nosuch",
    ] {
        s.run("Alpha", command).await;
    }

    // Admin feedback as a player.
    for command in [
        "banlist",
        "whitelist list",
        "whitelist add Charlie",
        "whitelist remove Charlie",
        "op Bravo",
        "deop Bravo",
        "save-off",
        "save-on",
    ] {
        s.run("Alpha", command).await;
    }

    // Suggestions (level 4).
    for text in [
        "/gamemode ",
        "/gamemode c",
        "/gamemode zzz",
        "/tp ",
        "/time set ",
        "/weather ",
        "/difficulty ",
        "/nosuchcommand ",
        "/gamerule keep",
        "/kick ",
    ] {
        s.suggest("Alpha", text).await;
    }

    // `/tick`: packets reach every player.
    s.run_masked("Alpha", "tick query", true).await;
    for command in [
        "tick freeze",
        "tick step 5",
        "tick step stop",
        "tick rate 40",
        "tick unfreeze",
        "tick rate 20",
    ] {
        s.run("Alpha", command).await;
    }
    s.run_masked("Alpha", "tick sprint 20", true).await;

    // RCON answers and broadcasts to operators.
    for command in [
        "list",
        "say hi from rcon",
        "nosuchcommand",
        "gamemode",
        "gamemode creative",
        "gamemode creative Bravo",
        "setworldspawn 1 64 2",
        "difficulty normal",
        // The rain stopped above, so this one changes no weather: nothing to wait for.
        "weather clear",
        "whitelist list",
        "help tp",
    ] {
        s.rcon(command).await;
    }
    s.rcon_masked("time query gametime", true).await;
    s.rcon_masked("tick query", true).await;

    // `deop` while online: level 0 again, same tree as on join.
    s.rcon("deop Alpha").await;
    s.keep_tree("Alpha", "deop");

    // Runtime kicks.
    s.rcon_leave("kick Bravo Bye", "Alpha").await;
    s.join("Bravo").await;
    s.rcon_leave("kick Bravo", "Alpha").await;
    s.join("Bravo").await;
    s.rcon_leave("ban Bravo Griefing", "Alpha").await;
    s.join("Bravo").await;
    s.rcon("pardon Bravo").await;
    s.join("Bravo").await;
    s.finish().await
}

/// Paper and Plank differences of [`commands_differential`] (see the module docs).
const KNOWN: &[Known] = &[
    Known {
        label: "Alpha: /list @Alpha",
        paper: Expect::Has("command.unknown.command"),
        plank: Expect::Has("commands.list.players"),
        why: "known-differences: `Tree by op level`",
    },
    Known {
        label: "Bravo: /deop NeverJoined @Bravo",
        paper: Expect::Has("commands.deop.failed"),
        plank: Expect::Has("command.unknown.command"),
        why: "known-differences: `Tree by op level`",
    },
    Known {
        label: "tree op0: roots only Plank gives",
        paper: Expect::Is(""),
        plank: Expect::Is("list random"),
        why: "known-differences: `Tree by op level`",
    },
    Known {
        label: "tree op2: roots only Plank gives",
        paper: Expect::Is(""),
        plank: Expect::Is("plank"),
        why: "known-differences: `Command tree comparison`",
    },
    Known {
        label: "tree op4: roots only Plank gives",
        paper: Expect::Is(""),
        plank: Expect::Is("plank"),
        why: "known-differences: `Command tree comparison`",
    },
    Known {
        label: "tree op2: implemented roots Plank holds back",
        paper: Expect::Is(""),
        plank: Expect::Is(
            "ban ban-ip banlist deop kick op pardon pardon-ip save-all save-off save-on \
             setidletimeout stop tick transfer whitelist",
        ),
        why: "known-differences: `Tree by op level`",
    },
    Known {
        label: "chat_type registry",
        paper: Expect::Is(
            "minecraft:chat minecraft:emote_command minecraft:msg_command_incoming \
             minecraft:msg_command_outgoing paper:raw minecraft:say_command \
             minecraft:team_msg_command_incoming minecraft:team_msg_command_outgoing",
        ),
        plank: Expect::Is(
            "minecraft:chat minecraft:emote_command minecraft:msg_command_incoming \
             minecraft:msg_command_outgoing minecraft:say_command \
             minecraft:team_msg_command_incoming minecraft:team_msg_command_outgoing",
        ),
        why: "known-differences: `Chat type registry`",
    },
];

/// Narrow exceptions of [`commands_differential`].
const RULES: &[Rule] = &[Rule {
    label: "rcon: op Alpha @Alpha",
    filter: OP_ROW,
    why: OP_ORDER,
}];

/// Why the rows of `op` compare as multisets.
const OP_ORDER: &str = "Paper builds the command tree on its asynchronous command pool, so it \
                        can go out before or after the broadcast";

/// The rows of `op`: Paper's order is free ([`OP_ORDER`]); Plank sends the event and the tree
/// together, before the broadcast.
const OP_ROW: Filter = Filter::PlankOrder("entity_event 28 | commands | system ");

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn commands_differential() {
    log_to_stdout();
    let setup = Setup {
        files: vec![("ops.json".to_owned(), bravo_level_2())],
        ..Setup::default()
    };
    let (paper_report, plank_report) = on_both(|kind| {
        let server = Server::start(kind, &setup);
        runtime().block_on(feedback_script(&server))
    });

    let mut all = rows(&paper_report, &plank_report);
    let plank_all: BTreeSet<String> = vanilla_roots(Kind::Plank, &plank_report.trees["op4"])
        .into_keys()
        .collect();
    for (level, key) in [(0, "op0"), (2, "op2"), (4, "op4")] {
        all.extend(tree_rows(
            level,
            &paper_report.trees[key],
            &plank_report.trees[key],
            &plank_all,
        ));
    }
    let same = |report: &Report| (report.trees["deop"] == report.trees["op0"]).to_string();
    all.push(Row::new(
        "tree after deop equals the level-0 tree",
        same(&paper_report),
        same(&plank_report),
    ));
    for row in &all {
        println!(
            "{}\n  Paper: {}\n  Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    compare("commands_differential", &all, KNOWN, RULES);
}

// ---------------------------------------------------------------------------------------------
// Test 2: admin list files both ways and login refusals
// ---------------------------------------------------------------------------------------------

const ADMIN_FILES: [&str; 4] = [
    "ops.json",
    "whitelist.json",
    "banned-players.json",
    "banned-ips.json",
];

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A Gson admin-list date (`yyyy-MM-dd HH:mm:ss Z`) as `@<unix seconds>`, so dates written
/// in different time zones compare; anything else is returned as is.
fn instant(text: &str) -> String {
    let parse = || -> Option<i64> {
        let (date, rest) = text.split_once(' ')?;
        let (time, zone) = rest.split_once(' ')?;
        let mut ymd = date.split('-').map(|part| part.parse::<i64>().ok());
        let (year, month, day) = (ymd.next()??, ymd.next()??, ymd.next()??);
        let mut hms = time.split(':').map(|part| part.parse::<i64>().ok());
        let (hour, minute, second) = (hms.next()??, hms.next()??, hms.next()??);
        let sign = match zone.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let digits = zone.get(1..5)?;
        let offset = digits.get(0..2)?.parse::<i64>().ok()? * 3600
            + digits.get(2..4)?.parse::<i64>().ok()? * 60;
        Some(
            days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second
                - sign * offset,
        )
    };
    parse().map_or_else(|| text.to_owned(), |secs| format!("@{secs}"))
}

/// The entries of an admin file as a sorted set of canonical lines (keys sorted, dates as
/// instants; `created` replaced by `<created>` when `mask_created`).
fn entry_set(text: &str, mask_created: bool) -> BTreeSet<String> {
    let Ok(serde_json::Value::Array(entries)) = serde_json::from_str::<serde_json::Value>(text)
    else {
        return BTreeSet::from([format!("<not a JSON array: {text:?}>")]);
    };
    entries
        .iter()
        .map(|entry| {
            let Some(map) = entry.as_object() else {
                return format!("<not an object: {entry}>");
            };
            let mut fields: Vec<(String, String)> = map
                .iter()
                .map(|(k, v)| {
                    let value = match (k.as_str(), v) {
                        ("created", _) if mask_created => "<created>".to_owned(),
                        ("created" | "expires", serde_json::Value::String(s)) => instant(s),
                        _ => v.to_string(),
                    };
                    (k.clone(), value)
                })
                .collect();
            fields.sort();
            fields
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// The field order of an admin file: the keys of its longest entry, in written order (entries
/// without an optional field, like a ban without a reason, just leave it out).
fn key_order(text: &str) -> String {
    let mut longest: Vec<String> = Vec::new();
    let mut keys = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('}') {
            if keys.len() > longest.len() {
                longest = std::mem::take(&mut keys);
            }
            keys.clear();
        } else if let Some(key) = line
            .strip_prefix('"')
            .and_then(|l| l.split_once("\":"))
            .map(|(k, _)| k)
        {
            keys.push(key.to_owned());
        }
    }
    longest.join(",")
}

fn set_text(set: &BTreeSet<String>) -> String {
    set.iter().cloned().collect::<Vec<_>>().join(" ; ")
}

/// The RCON commands both servers run to write their admin lists.
const WRITE_COMMANDS: &[&str] = &[
    "op Opal",
    "op Opal",
    "op Neo",
    "deop Neo",
    "deop Neo",
    "whitelist add Wanda",
    "whitelist add Wanda",
    "whitelist add Carl",
    "whitelist remove Carl",
    "whitelist remove Carl",
    "ban Carl Griefing",
    "ban Carl Again",
    "ban Dave",
    "ban Eve",
    "pardon Eve",
    "pardon Eve",
    "ban-ip 203.0.113.7 spam",
    "ban-ip 198.51.100.1",
    "ban-ip 203.0.113.7",
    "ban-ip not-an-address",
    "pardon-ip 192.0.2.1",
    "pardon-ip not-an-address",
    "banlist",
    "banlist players",
    "banlist ips",
    "whitelist list",
];

/// Writes the admin lists through RCON; returns the four files.
fn write_lists(server: &Server, report: &mut Report) -> Vec<(String, String)> {
    let mut rcon = server.connect();
    for command in WRITE_COMMANDS {
        let answer = rcon.command(command).unwrap();
        report.put(format!("write: {command}"), answer);
    }
    server.wait_for_lists(|name, text| match name {
        "ops.json" => text.contains("Opal") && !text.contains("Neo"),
        "whitelist.json" => text.contains("Wanda") && !text.contains("Carl"),
        "banned-players.json" => {
            text.contains("Carl") && text.contains("Dave") && !text.contains("Eve")
        }
        "banned-ips.json" => text.contains("198.51.100.1") && text.contains("203.0.113.7"),
        _ => true,
    });
    ADMIN_FILES
        .iter()
        .map(|name| {
            let text = server.read_file(name);
            report.put(format!("written {name}"), set_text(&entry_set(&text, true)));
            report.put(format!("written {name} field order"), key_order(&text));
            ((*name).to_owned(), text)
        })
        .collect()
}

/// The other server's files plus hand-made entries: an operator who bypasses the player
/// limit, out-of-range and missing levels, a ban with an expiry, an expired ban.
fn with_edge_entries(files: &[(String, String)]) -> Vec<(String, String)> {
    let uuid = |name: &str| offline_uuid(name).to_string();
    files
        .iter()
        .map(|(name, text)| {
            let mut entries: Vec<serde_json::Value> = serde_json::from_str(text).unwrap();
            match name.as_str() {
                "ops.json" => {
                    entries.push(serde_json::json!({
                        "uuid": uuid("Boss"), "name": "Boss", "level": 4,
                        "bypassesPlayerLimit": true,
                    }));
                    entries.push(serde_json::json!({
                        "uuid": uuid("Lvl9"), "name": "Lvl9", "level": 9,
                        "bypassesPlayerLimit": false,
                    }));
                    entries.push(serde_json::json!({
                        "uuid": uuid("NoLvl"), "name": "NoLvl",
                    }));
                }
                "banned-players.json" => {
                    entries.push(serde_json::json!({
                        "uuid": uuid("Tim"), "name": "Tim",
                        "created": "2026-01-01 00:00:00 +0000", "source": "Server",
                        "expires": "2099-01-01 00:00:00 +0000", "reason": "Timed",
                    }));
                    entries.push(serde_json::json!({
                        "uuid": uuid("Old"), "name": "Old",
                        "created": "1999-01-01 00:00:00 +0000", "source": "Server",
                        "expires": "2000-01-01 00:00:00 +0000", "reason": "Expired",
                    }));
                }
                _ => {}
            }
            (
                name.clone(),
                serde_json::to_string_pretty(&entries).unwrap(),
            )
        })
        .collect()
}

/// Pairs of commands that make a server save each list without changing it at the end. The
/// first adds a marker to the file, the second removes it again, so the test can wait for each
/// asynchronous write to land by its contents instead of guessing a delay.
const TOUCH_COMMANDS: [(&str, &str, &str); 4] = [
    ("ops.json", "op Tmp", "deop Tmp"),
    (
        "whitelist.json",
        "whitelist add Tmp",
        "whitelist remove Tmp",
    ),
    ("banned-players.json", "ban Tmp", "pardon Tmp"),
    (
        "banned-ips.json",
        "ban-ip 192.0.2.99",
        "pardon-ip 192.0.2.99",
    ),
];

/// Loads `files` (another server's lists plus edge entries), saves them again and checks the
/// login refusals. `files` is what the server started with.
async fn load_and_login_script(server: &Server, files: &[(String, String)]) -> Report {
    let mut s = Script::new(
        server,
        &["Carl", "Tim", "Old", "Zed", "Wanda", "Opal", "Boss"],
    );
    for command in [
        "banlist",
        "banlist players",
        "banlist ips",
        "whitelist list",
    ] {
        let answer = s.quietly(command);
        s.report.put(format!("loaded: {command}"), answer);
    }
    // Each touch command is undone right after: wait for its marker to appear on disk and
    // then disappear, so both writes are done before the files are read back (a slow writer
    // once left one of these entries behind).
    for (name, add, remove) in TOUCH_COMMANDS {
        let marker = if name == "banned-ips.json" {
            "192.0.2.99"
        } else {
            "Tmp"
        };
        s.quietly(add);
        server.wait_for_lists(|file, text| file != name || text.contains(marker));
        s.quietly(remove);
        server.wait_for_lists(|file, text| file != name || !text.contains(marker));
    }
    for (name, input) in files {
        let saved = server.read_file(name);
        let (before, after) = (entry_set(input, false), entry_set(&saved, false));
        let lost: Vec<&String> = before.difference(&after).collect();
        let gained: Vec<&String> = after.difference(&before).collect();
        s.report.put(
            format!("resaved {name}"),
            format!("lost {lost:?}; gained {gained:?}"),
        );
    }

    // Refusals (max-players is 1).
    s.join("Carl").await; // banned with a reason
    s.join("Tim").await; // banned until 2099
    s.join("Old").await; // the ban expired: joins
    s.quit("Old").await;
    s.rcon("whitelist on").await;
    s.join("Zed").await; // not whitelisted
    s.join("Carl").await; // banned and not whitelisted: the ban wins
    s.join("Wanda").await; // whitelisted: joins and fills the server
    s.join("Opal").await; // operator without the bypass: full
    s.join("Boss").await; // operator with the bypass: joins
    s.quit("Boss").await;
    s.rcon("whitelist off").await;
    // An IP ban covers every test client (they all connect from the same address), so it
    // comes last.
    s.rcon_masked("ban-ip Wanda Spam", true).await;
    s.join("Wanda").await; // IP-banned
    s.rcon("whitelist on").await;
    s.join("Zed").await; // IP-banned and not whitelisted: the whitelist wins
    s.rcon_masked("banlist ips", true).await;
    s.finish().await
}

/// Paper and Plank differences of [`admin_files_differential`].
const KNOWN_ADMIN: &[Known] = &[
    Known {
        label: "write: banlist",
        paper: Expect::Is(
            "There are 4 ban(s):Carl was banned by Rcon: GriefingDave was banned by Rcon: Banned \
             by an operator.198.51.100.1 was banned by Rcon: Banned by an operator.203.0.113.7 \
             was banned by Rcon: spam",
        ),
        plank: Expect::Is(
            "There are 4 ban(s):Carl was banned by Rcon: GriefingDave was banned by Rcon: Banned \
             by an operator.203.0.113.7 was banned by Rcon: spam198.51.100.1 was banned by Rcon: \
             Banned by an operator.",
        ),
        why: "Paper lists (and writes) bans in Java HashMap order of the key; Plank in \
              insertion order (the files compare as sets). known-differences: `/banlist` order",
    },
    Known {
        label: "write: banlist ips",
        paper: Expect::Is(
            "There are 2 ban(s):198.51.100.1 was banned by Rcon: Banned by an operator.\
             203.0.113.7 was banned by Rcon: spam",
        ),
        plank: Expect::Is(
            "There are 2 ban(s):203.0.113.7 was banned by Rcon: spam198.51.100.1 was banned by \
             Rcon: Banned by an operator.",
        ),
        why: "as above",
    },
    Known {
        label: "rcon: banlist ips answer",
        paper: Expect::Is(
            "There are # ban(s):#.#.#.# was banned by Rcon: Banned by an operator.#.#.#.# was \
             banned by Rcon: Spam#.#.#.# was banned by Rcon: spam",
        ),
        plank: Expect::Is(
            "There are # ban(s):#.#.#.# was banned by Rcon: Banned by an operator.#.#.#.# was \
             banned by Rcon: spam#.#.#.# was banned by Rcon: Spam",
        ),
        why: "as above (the address the server sees differs too: masked)",
    },
];

#[test]
#[ignore = "differential: needs Docker (two throwaway Papers)"]
fn admin_files_differential() {
    log_to_stdout();
    // 1. Each server writes the lists for the same RCON commands.
    let ((mut paper_report, paper_files), (mut plank_report, plank_files)) = on_both(|kind| {
        let mut report = Report::default();
        let server = Server::start(kind, &Setup::default());
        let files = write_lists(&server, &mut report);
        (report, files)
    });

    // 2. Each loads the other's files (plus edge entries), saves them again, and refuses
    //    logins with them.
    let plank_input = with_edge_entries(&paper_files);
    let paper_input = with_edge_entries(&plank_files);
    let (paper_load, plank_load) = on_both(|kind| {
        let input = match kind {
            Kind::Paper => &paper_input,
            Kind::Plank => &plank_input,
        };
        let setup = Setup {
            files: input.clone(),
            max_players: Some(1),
            ..Setup::default()
        };
        let server = Server::start(kind, &setup);
        runtime().block_on(load_and_login_script(&server, input))
    });
    paper_report.rows.extend(paper_load.rows);
    plank_report.rows.extend(plank_load.rows);

    let all = rows(&paper_report, &plank_report);
    for row in &all {
        println!(
            "{}\n  Paper: {}\n  Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    compare("admin_files_differential", &all, KNOWN_ADMIN, &[]);
}

/// `/op` of an offline player known to `usercache.json`, typed in a different case: the
/// cache answers first with the recorded name and UUID (Paper's
/// `CachedUserNameToIdResolver`), not the offline UUID of the typed text.
#[test]
#[ignore = "differential: needs Docker (two throwaway Papers)"]
fn op_an_offline_name_known_to_the_user_cache() {
    log_to_stdout();
    let uuid = offline_uuid("CachedSteve");
    let cache = format!(
        r#"[{{"name":"CachedSteve","uuid":"{uuid}","expiresOn":"2099-01-01 00:00:00 +0000"}}]"#
    );
    let setup = Setup {
        files: vec![("usercache.json".to_owned(), cache)],
        ..Setup::default()
    };
    let (paper_report, plank_report) = on_both(|kind| {
        let mut report = Report::default();
        let server = Server::start(kind, &setup);
        let mut rcon = server.connect();
        let answer = rcon.command("op cachedsteve").unwrap();
        report.put("op cachedsteve", answer);
        server.wait_for_lists(|name, text| name != "ops.json" || text.contains(&uuid.to_string()));
        let ops = server.read_file("ops.json");
        report.put("ops.json", set_text(&entry_set(&ops, true)));
        report
    });
    let all = rows(&paper_report, &plank_report);
    for row in &all {
        println!(
            "{}\n  Paper: {}\n  Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    compare("op_an_offline_name_known_to_the_user_cache", &all, &[], &[]);
}

#[test]
fn canonical_forms() {
    let tag = Tag::Compound(
        plank_nbt::Compound::new()
            .with("translate", "a.b")
            .with("color", "red")
            .with(
                "with",
                Tag::List(vec![
                    Tag::Compound(plank_nbt::Compound::new().with("text", "x")),
                    Tag::Compound(plank_nbt::Compound::new().with("", "\n")),
                ]),
            ),
    );
    assert_eq!(
        canon(&tag),
        "{color: \"red\", translate: \"a.b\", with: [\"x\", \"\\n\"]}"
    );
    let json: serde_json::Value =
        serde_json::from_str(r#"{"translate":"a.b","with":[{"text":"x"}],"bold":true}"#).unwrap();
    assert_eq!(
        canon_json(&json),
        "{bold: 1b, translate: \"a.b\", with: [\"x\"]}"
    );
    assert_eq!(mask_digits("rate 20.0 at 12ms"), "rate #.# at #ms");
    assert_eq!(
        mask_dates(r#"{with: ["2099-01-01 at 00:00:00 UTC"]} 2 at 3"#),
        r#"{with: ["<date>"]} 2 at 3"#
    );
    assert_eq!(instant("1970-01-02 00:00:00 +0000"), "@86400");
    assert_eq!(instant("1970-01-01 19:00:00 -0500"), "@86400");
    assert_eq!(instant("forever"), "forever");
    let set = entry_set(
        r#"[{"uuid":"u","name":"n","created":"1970-01-01 00:00:01 +0000","expires":"forever"}]"#,
        false,
    );
    assert_eq!(
        set_text(&set),
        r#"created=@1 expires=forever name="n" uuid="u""#
    );
    assert_eq!(
        key_order("[\n  {\n    \"uuid\": \"u\",\n    \"name\": \"n\"\n  }\n]"),
        "uuid,name"
    );
    assert_eq!(
        key_order(
            "[\n  {\n    \"ip\": \"a\"\n  },\n  {\n    \"ip\": \"b\",\n    \"reason\": \"r\"\n  }\n]"
        ),
        "ip,reason"
    );
}

// ---------------------------------------------------------------------------------------------
// Test 3: execute store and if/unless against Paper
// ---------------------------------------------------------------------------------------------

/// A short script of execute commands; their answers and the chat they cause must match.
async fn execute_script(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha"]);
    s.join("Alpha").await;
    // Setup: those commands' own feedback differs between Paper and Plank for reasons
    // outside /execute (display names in brackets), so only their effects are compared.
    s.quietly("scoreboard objectives add points dummy");
    s.quietly("scoreboard players set Alpha points 5");
    s.quietly("bossbar add test:bar Test");
    for command in [
        "execute store result storage test:store value int 3 run setblock 1 -60 1 minecraft:stone",
        "data get storage test:store value",
        "execute store result block 0 -60 0 y int 2 run setblock 2 -60 2 minecraft:stone",
        "data get block 0 -60 0 y",
        "execute store result score @a points run setblock 3 -60 3 minecraft:stone",
        "execute store success score Alpha points run data get storage test:missing x",
        "execute if block 1 -60 1 minecraft:stone run say block-yes",
        "execute if block 1 -60 1 minecraft:dirt run say block-no",
        "execute unless block 1 -60 1 minecraft:dirt run say unless-yes",
        "execute if loaded 0 -60 0 run say loaded",
        "execute if dimension minecraft:overworld run say dimension",
        "execute if blocks 1 -60 1 1 -60 1 2 -60 2 all run say blocks-yes",
        "setblock 2 -60 2 minecraft:dirt",
        "execute if blocks 1 -60 1 1 -60 1 2 -60 2 all run say blocks-no",
        "execute if data storage test:store value run say data-yes",
        "execute if data storage test:store missing run say data-no",
        "execute store result bossbar test:bar value run setblock 4 -60 4 minecraft:stone",
        "execute on passengers run say passengers",
        "item replace entity Alpha weapon.mainhand with minecraft:stick 5",
        "execute if items entity Alpha weapon.mainhand minecraft:stick run say items-yes",
        "execute if items entity Alpha weapon.mainhand minecraft:dirt run say items-no",
        "execute unless items entity Alpha weapon.mainhand minecraft:dirt run say items-unless",
        "execute if items entity Alpha weapon.mainhand minecraft:stick",
        "setblock 0 -60 0 minecraft:chest",
        "item replace block 0 -60 0 container.0 with minecraft:apple 3",
        "execute if items block 0 -60 0 container.0 minecraft:apple run say block-items-yes",
        "execute if items block 0 -60 0 container.0 minecraft:apple",
        "execute if items block 0 -59 0 container.0 minecraft:apple run say not-a-container",
        "execute if predicate {type:\"minecraft:random_chance\",chance:1.0} run say predicate-yes",
        "execute if predicate {type:\"minecraft:random_chance\",chance:0.0} run say predicate-no",
        "execute unless predicate {type:\"minecraft:random_chance\",chance:0.0} run say predicate-unless",
        "execute positioned 1 -60 1 if predicate {type:\"minecraft:location_check\",predicate:{block:{blocks:\"minecraft:stone\"}}} run say predicate-location",
        "execute if predicate minecraft:nope run say predicate-id",
        "execute as Alpha if predicate {type:\"minecraft:entity_properties\",entity:\"this\",predicate:{}} run say predicate-entity",
        "execute if predicate {type:\"minecraft:entity_properties\",entity:\"this\",predicate:{}} run say predicate-console",
        // An empty swizzle aligns nothing, and the invalid one has vanilla's message.
        "execute align  run say align-empty",
        "execute align q",
        // Java's narrowing into a byte and a short.
        "execute store result storage test:store cast_byte byte 200 run setblock 6 -60 6 minecraft:stone",
        "data get storage test:store cast_byte",
        "execute store result storage test:store cast_short short 40000 run setblock 7 -60 7 minecraft:stone",
        "data get storage test:store cast_short",
        // A missing score is false even when the range holds 0; unless passes.
        "execute if score Nobody points matches 0.. run say score-missing-if",
        "execute unless score Nobody points matches 0.. run say score-missing-unless",
        "execute unless score Alpha points = Nobody points run say score-missing-compare",
        // A bare condition reports vanilla's pass or fail, and an unknown objective is an error.
        "execute if score Alpha points matches 0..",
        "execute if score Alpha points matches 10..",
        "execute if score Alpha nope matches 0",
        // Block entities compare by type and custom data, not by position.
        "setblock 8 -60 8 chest",
        "setblock 9 -60 9 chest",
        "item replace block 8 -60 8 container.0 with minecraft:apple 2",
        "item replace block 9 -60 9 container.0 with minecraft:apple 2",
        "execute if blocks 8 -60 8 8 -60 8 9 -60 9 all run say blocks-same-block-entity",
        "item replace block 9 -60 9 container.0 with minecraft:dirt 2",
        "execute if blocks 8 -60 8 8 -60 8 9 -60 9 all run say blocks-different-block-entity",
    ] {
        s.rcon(command).await;
    }
    s.finish().await
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn execute_differential() {
    log_to_stdout();
    let setup = Setup::default();
    let (paper_report, plank_report) = on_both(|kind| {
        let server = Server::start(kind, &setup);
        runtime().block_on(execute_script(&server))
    });
    let all = rows(&paper_report, &plank_report);
    for row in &all {
        println!(
            "{}\n  Paper: {}\n  Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    compare("execute_differential", &all, &[], &[]);
}

// ---------------------------------------------------------------------------------------------
// Test 4: the commands-1 package (tag, teammsg, swing, rotate, spectate, enchant,
// random, ride, particle, setidletimeout, spreadplayers) against Paper
// ---------------------------------------------------------------------------------------------

/// One script per command of the package, in package order; the same lines on both
/// servers. Random draws (random value/roll, spreadplayers) are digit-masked.
async fn commands_1_script(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha", "Bravo"]);
    s.join("Alpha").await;
    s.join("Bravo").await;
    s.rcon("op Alpha").await;
    // Fixed spots and the animals the script rides and tags. The cows are selected by a
    // tag the summon sets, never by type alone: a Paper world can hold other cows, and an
    // unsorted type selector then picks whichever one it iterates first.
    s.quietly("tp Alpha 0 -60 0");
    s.quietly("tp Bravo 2 -60 0");
    s.quietly(
        "summon minecraft:cow 0 -60 0 {UUID:[I;11,22,33,44],Tags:[\"scene_cow\",\"spread_cow\"],NoAI:1b}",
    );
    s.quietly("summon minecraft:oak_boat 4 -60 4 {UUID:[I;143,154,165,176]}");
    s.settle().await;

    // `/ride` on the boat, before the cow can wander into it on its own (mobs board
    // boats), and the cow is moved away before the second dismount for the same reason.
    for command in [
        "ride @e[type=minecraft:cow,tag=scene_cow,limit=1] mount @e[type=minecraft:oak_boat,limit=1]",
        "ride @e[type=minecraft:cow,tag=scene_cow,limit=1] mount @e[type=minecraft:oak_boat,limit=1]",
        "ride @e[type=minecraft:oak_boat,limit=1] mount @e[type=minecraft:cow,tag=scene_cow,limit=1]",
        "ride @e[type=minecraft:cow,tag=scene_cow,limit=1] mount @s",
        "ride @e[type=minecraft:cow,tag=scene_cow,limit=1] dismount",
    ] {
        s.run("Alpha", command).await;
    }
    s.quietly("tp @e[type=minecraft:oak_boat,limit=1] 30 -60 30");
    s.settle().await;
    s.run(
        "Alpha",
        "ride @e[type=minecraft:cow,tag=scene_cow,limit=1] dismount",
    )
    .await;
    //
    // The locator bar is off for these rows: the waypoint link's Track-or-Update
    // depends on the last position it sent, which is history the rows do not test.
    s.quietly("gamerule locator_bar false");
    s.quietly("tp @e[type=minecraft:oak_boat,limit=1] 8 -60 8");
    s.settle().await;
    s.run("Alpha", "ride @s mount @e[type=minecraft:oak_boat,limit=1]")
        .await;
    // Boarding again at once, by hand (unlike the forced `/ride`): the
    // setup dismounts Alpha and the interact follows a settled step later.
    // A player boards again at once (Paper clears a player's boarding
    // cooldown on dismount; vanilla makes them wait 60 ticks). Remounted by
    // the setup, the sneaking interact refuses instead (the mounted rider
    // climbs off: holding shift dismounts, on both servers).
    //
    // The interact gets a boat of its own, freshly placed beside the
    // players: what a passenger update reaches depends on how far its
    // vehicle is tracked, which is not what these rows test, and no
    // wandering mob may share the boat.
    s.quietly("kill @e[type=minecraft:oak_boat,limit=1]");
    s.quietly("summon minecraft:oak_boat 8 -60 8 {UUID:[I;143,154,165,176]}");
    s.quietly("tp Alpha 8 -60 8");
    s.quietly("execute as Alpha run ride @s mount @e[type=minecraft:oak_boat,limit=1]");
    s.settle().await;
    let boat = uuid::Uuid::from_u128((0x8f_u128 << 96) | (0x9a << 64) | (0xa5 << 32) | 0xb0);
    s.interact_after(
        "Alpha",
        "execute as Alpha run ride @s dismount",
        boat,
        false,
    )
    .await;
    s.interact_after(
        "Alpha",
        "execute as Alpha run ride @s mount @e[type=minecraft:oak_boat,limit=1]",
        boat,
        true,
    )
    .await;
    s.run("Alpha", "ride @s dismount").await;
    s.quietly("tp @e[type=minecraft:oak_boat,limit=1] 30 -60 30");
    s.quietly("gamerule locator_bar true");
    s.settle().await;
    // Where the ride part left the cow: the spectate rows below teleport to it.
    s.rcon("data get entity @e[type=minecraft:cow,tag=scene_cow,limit=1] Pos")
        .await;

    // `/tag`.
    for command in [
        "tag @s add hero",
        "tag @s add hero",
        "tag @s list",
        "tag @a[tag=hero] add sidekick",
        "tag @s list",
        "tag @s remove sidekick",
        "tag @a add hero",
        "tag @a list",
        "tag @a remove hero",
        "tag @s remove hero",
        "tag @e[type=minecraft:cow,tag=scene_cow,limit=1] add farmer",
        "tag @e[type=minecraft:cow,tag=scene_cow,limit=1] list",
        "tag Nobody add x",
        "tag @s add",
    ] {
        s.run("Alpha", command).await;
    }
    s.run("Bravo", "tag @a add zzz").await;

    // `/teammsg`.
    for command in [
        "team add red",
        "team join red Alpha",
        "teammsg hello team",
        "team join red Bravo",
        "teammsg hello again",
    ] {
        s.run("Alpha", command).await;
    }
    s.run("Bravo", "tm from bravo").await;
    s.run("Alpha", "team leave Alpha").await;
    s.run("Alpha", "teammsg anyone").await;
    s.rcon("teammsg hi").await;

    // `/swing` (fixed spots again: the ride section left Alpha by the boat).
    s.quietly("tp Alpha 0 -60 0");
    s.quietly("tp Bravo 2 -60 0");
    s.settle().await;
    for command in [
        "swing",
        "swing Bravo offhand stab 10",
        "swing @e[type=minecraft:cow,tag=scene_cow,limit=1] mainhand whack 3",
        "swing @e[type=minecraft:oak_boat,limit=1]",
        "swing @s mainhand bogus",
    ] {
        s.run("Alpha", command).await;
    }
    s.run("Bravo", "swing").await;

    // `/rotate` (back at the fixed spots: the ride section left Alpha by the boat).
    s.quietly("tp Alpha 0 -60 0");
    s.quietly("tp Bravo 2 -60 0");
    s.settle().await;
    for command in [
        "rotate Bravo 90 45",
        "rotate Bravo ~10 ~-5",
        "tp Bravo 10 -60 10",
        "rotate Bravo facing entity Alpha",
        "rotate Bravo facing entity Alpha eyes",
        "rotate Bravo facing 0 -60 0",
        "rotate @e[type=minecraft:cow,tag=scene_cow,limit=1] 30 10",
        "rotate @e[type=minecraft:cow,tag=scene_cow,limit=1] 0 400",
    ] {
        s.run("Alpha", command).await;
    }

    // `/spectate`.
    for command in [
        "gamemode spectator Alpha",
        "spectate @e[type=minecraft:cow,tag=scene_cow,limit=1]",
        "spectate @e[type=minecraft:cow,tag=scene_cow,limit=1]",
        "spectate",
        "spectate",
        "gamemode spectator Bravo",
        "spectate @e[type=minecraft:cow,tag=scene_cow,limit=1] Bravo",
        "gamemode survival Alpha",
        "gamemode survival Bravo",
        "spectate",
        "spectate Alpha",
    ] {
        s.run("Alpha", command).await;
    }

    // `/enchant`.
    s.quietly("item replace entity Alpha weapon.mainhand with minecraft:diamond_sword");
    for command in [
        "enchant Alpha minecraft:sharpness 3",
        "enchant Alpha minecraft:sharpness",
        "enchant Alpha minecraft:smite",
        "enchant Alpha minecraft:unbreaking 6",
        "enchant Alpha minecraft:nope",
    ] {
        s.run("Alpha", command).await;
    }
    s.quietly("item replace entity Alpha weapon.mainhand with minecraft:air");
    for command in [
        "enchant Alpha minecraft:sharpness",
        "enchant @e[type=minecraft:oak_boat,limit=1] minecraft:sharpness",
        "enchant @a minecraft:unbreaking",
        "enchant @e[type=minecraft:zombie,tag=scene_cow] minecraft:sharpness 10",
    ] {
        s.run("Alpha", command).await;
    }

    // `/random` (draws masked; resets and errors exact).
    s.run("Bravo", "random value 5..5").await;
    s.run("Alpha", "random value 5..5").await;
    s.run("Alpha", "random value -2147483648..2147483647").await;
    s.run_masked("Alpha", "random value 1..100 test:seq", true)
        .await;
    s.run_masked("Alpha", "random roll 1..100 test:seq", true)
        .await;
    s.run("Alpha", "random reset test:seq 42").await;
    s.run_masked("Alpha", "random value 1..100 test:seq", true)
        .await;
    s.suggest("Alpha", "/random value 1..100 ").await;
    s.run("Alpha", "random reset *").await;
    s.run("Alpha", "random reset *").await;
    s.run("Bravo", "random reset *").await;
    s.run_masked("Bravo", "random value 1..100", true).await;

    // `/particle` (back at the fixed spots after the ride section).
    s.quietly("tp Alpha 0 -60 0");
    s.quietly("tp Bravo 2 -60 0");
    s.settle().await;
    for command in [
        "particle minecraft:smoke",
        "particle minecraft:dust{color:16711680,scale:2} 0 -60 0 0 0 0 5",
        "particle minecraft:item{item:\"minecraft:armadillo_scute\"} 0 -60 0 0 0 0 1",
        "particle minecraft:smoke 0 -60 0 0 0 0 1 normal Bravo",
        "particle minecraft:nope",
        "particle minecraft:dust{scale:2}",
    ] {
        s.run("Alpha", command).await;
    }

    // `/setidletimeout`.
    s.rcon("setidletimeout 5").await;
    s.rcon("setidletimeout 0").await;
    s.run("Bravo", "setidletimeout 1").await;

    // `/spreadplayers` (the draws are masked; the refusals are exact). The tag selects the
    // cows this script summoned, not any other cow of the world.
    s.quietly("fill -10 -61 -10 10 -61 10 minecraft:stone");
    s.quietly("summon minecraft:cow 0 -60 0 {UUID:[I;55,66,77,88],Tags:[\"spread_cow\"]}");
    s.quietly("summon minecraft:cow 1 -60 1 {UUID:[I;77,88,99,111],Tags:[\"spread_cow\"]}");
    s.rcon_masked(
        "spreadplayers 0 0 1 10 false @e[type=minecraft:cow,tag=spread_cow]",
        true,
    )
    .await;
    s.run("Alpha", "spreadplayers 0 0 1 10 under -100 false @s")
        .await;
    s.run_masked(
        "Alpha",
        "spreadplayers 0 0 1000 5 false @e[type=minecraft:cow,tag=spread_cow]",
        true,
    )
    .await;
    // A wide range, mostly outside the loaded chunks: the candidates' chunks
    // are loaded or generated to read their top block, on both servers.
    s.rcon_masked(
        "spreadplayers 0 0 1 300 false @e[type=minecraft:cow,tag=spread_cow]",
        true,
    )
    .await;
    s.finish().await
}

/// The second packet Paper sends for a team it has just created, with the values of the
/// first (known-differences: `Team created by command`).
const RED_SENT_AGAIN: &str = "set_player_team Change red params display \"red\" ff true see true \
    tag always coll always color None prefix \"\" suffix \"\" players None";
const BLUE_SENT_AGAIN: &str = "set_player_team Change blue params display \"blue\" ff true see \
    true tag always coll always color None prefix \"\" suffix \"\" players None";
/// The row of a `team add` for each player.
const TEAM_ADDED: Filter = Filter::PaperOnly {
    lines: &[&[RED_SENT_AGAIN]],
    unordered: false,
};
/// The rows that create the teams red and blue.
const TEAMS_ADDED: Filter = Filter::PaperOnly {
    lines: &[&[RED_SENT_AGAIN], &[BLUE_SENT_AGAIN]],
    unordered: false,
};
const TEAM_WHY: &str = "known-differences: `Team created by command`";
/// Paper and Plank differences of [`commands_1_differential`].
const KNOWN_1: &[Known] = &[
    Known {
        label: "Bravo: /random value 5..5 @Bravo",
        paper: Expect::Has("command.unknown.command"),
        plank: Expect::Has("commands.random.error.range_too_small"),
        why: "known-differences: `Tree by op level` (Paper does not give /random to a level-0 \
              player; vanilla's base command needs no permission)",
    },
    Known {
        label: "Bravo: /random reset * @Bravo",
        paper: Expect::Has("command.unknown.command"),
        plank: Expect::Has("command.unknown.argument"),
        why: "as above (Plank has the root but not the gamemaster reset branch)",
    },
    Known {
        label: "Bravo: /random value 1..100 @Bravo",
        paper: Expect::Has("command.unknown.command"),
        plank: Expect::Has("commands.random.sample.success"),
        why: "as above",
    },
];

/// Narrow exceptions of [`commands_1_differential`].
const RULES_1: &[Rule] = &[
    Rule {
        label: "Alpha: /team add red @Alpha",
        filter: TEAM_ADDED,
        why: TEAM_WHY,
    },
    Rule {
        label: "Alpha: /team add red @Bravo",
        filter: TEAM_ADDED,
        why: TEAM_WHY,
    },
    Rule {
        label: "Alpha: interact sneak 0000008f-0000-009a-0000-00a5000000b0 @Alpha",
        filter: Filter::Unordered,
        why: "the packets of the setup's dismount and of the interact interleave either way",
    },
    Rule {
        label: "rcon: op Alpha @Alpha",
        filter: OP_ROW,
        why: OP_ORDER,
    },
    Rule {
        label: "Alpha: /enchant Alpha minecraft:sharpness @Alpha",
        filter: Filter::NoWaypoints,
        why: "the waypoint remake of the earlier teleport lands in this row or before it",
    },
    Rule {
        label: "Alpha: /gamemode spectator Bravo @Alpha",
        filter: Filter::NoWaypoints,
        why: IN_FLIGHT_MOVES,
    },
    Rule {
        label: "Alpha: /gamemode spectator Bravo @Bravo",
        filter: Filter::NoWaypoints,
        why: IN_FLIGHT_MOVES,
    },
    Rule {
        label: "Alpha: /gamemode survival Alpha @Alpha",
        filter: Filter::NoWaypoints,
        why: IN_FLIGHT_MOVES,
    },
    Rule {
        label: "Alpha: /gamemode survival Bravo @Alpha",
        filter: Filter::NoWaypoints,
        why: IN_FLIGHT_MOVES,
    },
];

/// Why the waypoint lines around the spectator changes are dropped.
const IN_FLIGHT_MOVES: &str = "the test client's own fall and correction packets are still in \
                               flight: the waypoint lines they cause land in this row or a \
                               neighbour";

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn commands_1_differential() {
    log_to_stdout();
    let setup = Setup::default();
    let (paper_report, plank_report) = on_both(|kind| {
        let server = Server::start(kind, &setup);
        runtime().block_on(commands_1_script(&server))
    });
    let all = rows(&paper_report, &plank_report);
    for row in &all {
        println!(
            "{}\n  Paper: {}\n  Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    compare("commands_1_differential", &all, KNOWN_1, RULES_1);
}

// ---------------------------------------------------------------------------------------------
// Test: the commands-2 group (`waypoint`, `dialog`, `stopwatch`, `fetchprofile`)
// ---------------------------------------------------------------------------------------------

async fn commands_2_script(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha", "Bravo"]);
    // The empty waypoint list, from the console before anyone joins.
    s.rcon("waypoint list").await;
    s.join("Alpha").await;
    s.join("Bravo").await;
    s.rcon("op Alpha").await;
    s.quietly("tp Alpha 0 -60 0");
    s.quietly("tp Bravo 2 -60 0");
    // Frozen, so its waypoint updates are the same on every run and server.
    s.quietly("summon minecraft:cow 0 -60 0 {UUID:[I;11,22,33,44],Tags:[\"scene_cow\"],NoAI:1b}");
    s.quietly("summon minecraft:arrow 1 -60 1 {UUID:[I;55,66,77,88]}");
    s.settle().await;

    // `/waypoint`.
    s.run("Alpha", "waypoint list").await;
    s.run("Bravo", "waypoint list").await;
    for command in [
        "waypoint modify @s color red",
        "waypoint modify Bravo color hex 00ff00",
        "waypoint modify Bravo color reset",
        "waypoint modify Bravo style set test:bowtie",
        "waypoint modify Bravo style reset",
        "waypoint modify @e[type=minecraft:cow,tag=scene_cow,limit=1] color blue",
        "waypoint modify @e[type=minecraft:arrow,limit=1] color red",
        "waypoint modify @a color red",
        "waypoint modify Nobody color red",
        "waypoint modify @s color bogus",
        "waypoint modify @s color hex zzzz",
        "waypoint bogus",
    ] {
        s.run("Alpha", command).await;
    }
    // A mob transmitter once its range is raised by `/attribute`.
    for command in [
        "attribute @e[type=minecraft:cow,tag=scene_cow,limit=1] minecraft:waypoint_transmit_range base set 100",
        "waypoint list",
        "waypoint modify @e[type=minecraft:cow,tag=scene_cow,limit=1] color hex ff0000",
        "attribute @e[type=minecraft:cow,tag=scene_cow,limit=1] minecraft:waypoint_transmit_range base set 0",
        "waypoint list",
    ] {
        s.run("Alpha", command).await;
    }
    // A player at transmit range 0 leaves the list too, and returns with it.
    for command in [
        "attribute @s minecraft:waypoint_transmit_range base set 0",
        "waypoint list",
        "attribute @s minecraft:waypoint_transmit_range base set 60000000",
        "waypoint list",
    ] {
        s.run("Alpha", command).await;
    }

    // `/scoreboard players operation`: the official integer arithmetic - `/=` floors
    // and `%=` keeps the divisor's sign on negatives, and one source after another is
    // applied (the max over both players). The operation's own feedback differs in
    // formatting (a known scoreboard-command difference), so its result is read back
    // with `execute if score`.
    s.quietly("scoreboard objectives add op dummy");
    s.quietly("scoreboard players set #f op -7");
    s.quietly("scoreboard players set #b op 2");
    s.quietly("scoreboard players operation #f op /= #b op");
    s.quietly("scoreboard players set #m op -7");
    s.quietly("scoreboard players set #b op 3");
    s.quietly("scoreboard players operation #m op %= #b op");
    s.quietly("scoreboard players set #t op 0");
    s.quietly("scoreboard players set Alpha op 5");
    s.quietly("scoreboard players set Bravo op 9");
    s.quietly("scoreboard players operation #t op > @a op");
    s.settle().await;
    s.run(
        "Alpha",
        "execute if score #f op matches -4 run say floor-division",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #m op matches 2 run say positive-modulo",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #t op matches 9 run say max-over-sources",
    )
    .await;

    // `/dialog`.
    for command in [
        "dialog show @s minecraft:custom_options",
        "dialog show @s {type:\"minecraft:notice\",title:{text:\"Hi\"}}",
        "dialog show @a minecraft:server_links",
        "dialog clear @s",
        "dialog clear @a",
        "dialog show @s minecraft:no_such_dialog",
        "dialog show @s {type:\"minecraft:no_such_type\"}",
        "dialog show @s {type:\"minecraft:notice\"}",
        "dialog show @s {type:\"minecraft:confirmation\",title:\"T\",yes:{label:\"Y\"}}",
        "dialog show @s {type:\"minecraft:notice\",title:\"T\",action:{label:\"OK\",width:5000}}",
        "dialog show Nobody minecraft:custom_options",
        "dialog bogus @s",
    ] {
        s.run("Alpha", command).await;
    }
    s.run("Bravo", "dialog show @s minecraft:quick_actions")
        .await;
    // Every codec message the inline dialog validation can produce, one per
    // branch (the exact texts are Paper's).
    for command in [
        // Components.
        r#"dialog show @s {type:"minecraft:notice",title:5}"#,
        r#"dialog show @s {type:"minecraft:notice",title:{foo:"bar"}}"#,
        r#"dialog show @s {type:"minecraft:notice",title:{text:"T",extra:5}}"#,
        r#"dialog show @s {type:"minecraft:notice",title:{score:{objective:"o"}}}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",external_title:5}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",after_action:"bogus"}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",after_action:5}"#,
        // Bodies.
        r#"dialog show @s {type:"minecraft:notice",title:"T",body:5}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",body:[5]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",body:[{type:"minecraft:plain_message"}]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",body:[{type:"minecraft:plain_message",contents:"C",width:0}]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",body:[{type:"minecraft:bogus"}]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",body:[{type:"minecraft:item"}]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",body:[{type:"minecraft:item",item:"minecraft:nope"}]}"#,
        // Inputs.
        r#"dialog show @s {type:"minecraft:notice",title:"T",inputs:5}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",inputs:[5]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",inputs:[{type:"minecraft:boolean",label:"L"}]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",inputs:[{key:"bad name",type:"minecraft:boolean",label:"L"}]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",inputs:[{key:"k",type:"minecraft:bogus"}]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",inputs:[{key:"k",type:"minecraft:boolean"}]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",inputs:[{key:"k",type:"minecraft:text",label:"L",max_length:0}]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",inputs:[{key:"k",type:"minecraft:number_range",label:"L",start:0,end:1,step:0}]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",inputs:[{key:"k",type:"minecraft:number_range",label:"L",start:"x",end:1}]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",inputs:[{key:"k",type:"minecraft:single_option",label:"L",options:[]}]}"#,
        r#"dialog show @s {type:"minecraft:notice",title:"T",inputs:[{key:"k",type:"minecraft:single_option",label:"L",options:[{display:"D"}]}]}"#,
        // Buttons and actions.
        r#"dialog show @s {type:"minecraft:confirmation",title:"T",yes:5,no:{label:"N"}}"#,
        // Lists and the other dialog types.
        r#"dialog show @s {type:"minecraft:dialog_list",title:"T",dialogs:["minecraft:nope"]}"#,
        r#"dialog show @s {type:"minecraft:server_links",title:"T",columns:0}"#,
        r#"dialog show @s {type:"minecraft:server_links",title:"T",button_width:0}"#,
        r#"dialog show @s {type:"minecraft:multi_action",title:"T",actions:[]}"#,
    ] {
        s.run("Alpha", command).await;
    }

    // `/stopwatch` (queries masked: the elapsed time differs).
    s.run("Alpha", "stopwatch create test:main").await;
    for command in [
        "stopwatch create test:main",
        "stopwatch query test:gone",
        "stopwatch restart test:gone",
        "stopwatch remove test:gone",
        "execute if stopwatch test:main 0.. run say sw-in",
        "execute if stopwatch test:main 5.. run say sw-out",
        "execute unless stopwatch test:main 5.. run say sw-unless",
        "execute if stopwatch test:gone 0.. run say sw-gone",
        "execute if stopwatch test:gone 0..",
        "execute if stopwatch test:main 0..",
        "stopwatch restart test:main",
        "stopwatch remove test:main",
        "stopwatch query test:main",
        "stopwatch bogus test:main",
    ] {
        s.run("Alpha", command).await;
    }
    s.run_masked("Alpha", "stopwatch create test:timed", false)
        .await;
    s.run_masked("Alpha", "stopwatch query test:timed", true)
        .await;
    s.run_masked("Alpha", "stopwatch query test:timed 2.5", true)
        .await;

    // `/fetchprofile`: the entity forms and the invalid name are immediate;
    // the network lookups come last (their outcome depends on the network).
    for command in [
        "fetchprofile entity @s",
        "fetchprofile entity @e[type=minecraft:cow,tag=scene_cow,limit=1]",
        "fetchprofile entity @e[type=minecraft:mannequin,limit=1]",
        "fetchprofile name seventeen_chars_x",
        "fetchprofile entity Nobody",
    ] {
        s.run("Alpha", command).await;
    }
    // (No mannequin line: Plank's /summon refuses mannequins by design, so
    // the script cannot place one on both servers; the mannequin branch is
    // covered by a unit test with a directly filed record.)
    s.run_lookup("Alpha", "name", "fetchprofile name Notch")
        .await;
    s.run_lookup(
        "Alpha",
        "id",
        "fetchprofile id 069a79f4-44e9-4726-a5be-fca90e38aaf5",
    )
    .await;

    // Command result counters: `execute store result|success` over commands whose
    // targets only partly change, so the stored value and the printed count are the
    // changed count, not the target count. Each stored value is read back with an
    // `execute if score ... run say` row (the same say text on both servers when the
    // counter agrees).
    s.quietly("scoreboard objectives add counter dummy");
    // Amplifier 2 first, so the amplifier 1 gives below are refused however many
    // ticks have passed since (a same-amplifier refresh would be timing-dependent).
    s.quietly("effect give Alpha minecraft:speed 30 2");
    s.quietly("give Alpha minecraft:diamond_sword 1");
    s.quietly("enchant Alpha minecraft:sharpness 3");
    s.quietly("xp set Bravo 5 levels");
    s.settle().await;
    // effect give again: nothing applies (the stronger effect is already there).
    s.run(
        "Alpha",
        "execute store result score #res counter run effect give @s minecraft:speed 30 1",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 0 run say counter-effect",
    )
    .await;
    s.run(
        "Alpha",
        "execute store success score #res counter run effect give @s minecraft:speed 30 1",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 0 run say counter-effect-ok",
    )
    .await;
    // enchant again: incompatible for the single target, plain failure over @a.
    s.run(
        "Alpha",
        "execute store result score #res counter run enchant @s minecraft:sharpness 3",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 0 run say counter-enchant",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run enchant @a minecraft:sharpness",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 0 run say counter-enchant-all",
    )
    .await;
    // xp set points: Bravo (level 5) accepts 10, Alpha (level 0) does not.
    s.run(
        "Alpha",
        "execute store result score #res counter run xp set @a 10 points",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 1 run say counter-xp-set",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run xp set @a 3 levels",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 2 run say counter-xp-levels",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run xp add @a 0 points",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 2 run say counter-xp-add",
    )
    .await;
    // attribute base set returns 1 even when the value does not change.
    s.run("Alpha", "execute store result score #res counter run attribute @s minecraft:generic.movement_speed base set 0.1").await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 1 run say counter-attribute",
    )
    .await;
    s.run("Alpha", "execute store result score #res counter run attribute @s minecraft:generic.movement_speed base set 0.1").await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 1 run say counter-attribute-again",
    )
    .await;
    // gamemode to the mode already held changes nobody: result and success are 0.
    s.run(
        "Alpha",
        "execute store result score #res counter run gamemode survival @s",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 0 run say counter-gamemode",
    )
    .await;
    s.run(
        "Alpha",
        "execute store success score #res counter run gamemode survival @a",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 0 run say counter-gamemode-ok",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run gamemode creative @s",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 1 run say counter-gamemode-change",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run gamemode survival @s",
    )
    .await;
    // playsound: Bravo far away hears nothing at volume 1; a far source fails.
    s.quietly("tp Bravo 100 -60 0");
    s.run("Alpha", "execute store success score #res counter run playsound minecraft:entity.generic.explode master @a ~ ~ ~ 1 1").await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 1 run say counter-sound",
    )
    .await;
    s.run("Alpha", "execute store success score #res counter run playsound minecraft:entity.generic.explode master @a ~-100 ~ ~ 1 1").await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 0 run say counter-sound-far",
    )
    .await;
    // Out of range with a minimum volume: heard from two blocks away, towards the source.
    s.run(
        "Alpha",
        "playsound minecraft:entity.generic.explode master @a ~-100 ~ ~ 1 0.5 0.25",
    )
    .await;
    s.quietly("tp Bravo 2 -60 0");
    for command in [
        "stopsound @a",
        "stopsound @a master",
        "stopsound @a * minecraft:entity.generic.explode",
        "stopsound Bravo block minecraft:entity.generic.explode",
        "stopsound Nobody",
    ] {
        s.run("Alpha", command).await;
    }
    // scoreboard players: set tracks the value, add/remove/operation track the
    // resulting scores, reset prints objective and holder, get returns the score.
    s.run(
        "Alpha",
        "execute store result score #res counter run scoreboard players set @a counter 0",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 0 run say counter-set0",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run scoreboard players set Alpha counter 7",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 7 run say counter-set",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run scoreboard players add @a counter 1",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 9 run say counter-add",
    )
    .await;
    s.quietly("scoreboard players set #b counter 10");
    s.run("Alpha", "execute store result score #res counter run scoreboard players operation @a counter += #b counter").await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 29 run say counter-operation",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run scoreboard players get Alpha counter",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 18 run say counter-get",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run scoreboard players reset Alpha counter",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 1 run say counter-reset",
    )
    .await;
    // team leave counts only members: Alpha in, Bravo out; a second leave changes none.
    s.quietly("team add counterteam");
    s.quietly("team join counterteam Alpha");
    s.settle().await;
    s.run(
        "Alpha",
        "execute store result score #res counter run team leave @a",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 1 run say counter-leave",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run team leave @a",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 0 run say counter-leave-none",
    )
    .await;
    // bossbar returns: the new value/maximum, 0 for toggles, the player count, get.
    s.quietly("bossbar add counter:bar Counter");
    s.settle().await;
    s.run(
        "Alpha",
        "execute store result score #res counter run bossbar set counter:bar value 7",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 7 run say counter-bossbar-value",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run bossbar get counter:bar value",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 7 run say counter-bossbar-get",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run bossbar set counter:bar visible false",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 0 run say counter-bossbar-visible",
    )
    .await;
    s.run(
        "Alpha",
        "execute store result score #res counter run bossbar set counter:bar players @a",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 2 run say counter-bossbar-players",
    )
    .await;
    // trigger returns the amount (set) and the new score (add, plain).
    s.quietly("scoreboard objectives add trigg trigger");
    s.quietly("scoreboard players set Alpha trigg 10");
    s.quietly("scoreboard players enable Alpha trigg");
    s.settle().await;
    s.run(
        "Alpha",
        "execute store result score #res counter run trigger trigg set 42",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 42 run say counter-trigger-set",
    )
    .await;
    s.quietly("scoreboard players enable Alpha trigg");
    s.settle().await;
    s.run(
        "Alpha",
        "execute store result score #res counter run trigger trigg add 8",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 50 run say counter-trigger-add",
    )
    .await;
    s.quietly("scoreboard players enable Alpha trigg");
    s.settle().await;
    s.run(
        "Alpha",
        "execute store result score #res counter run trigger trigg",
    )
    .await;
    s.run(
        "Alpha",
        "execute if score #res counter matches 51 run say counter-trigger",
    )
    .await;
    s.finish().await
}

/// Narrow exceptions of [`commands_2_differential`]; `log` is [`FAILED_LOOKUPS`].
fn rules_2(log: &[String]) -> [Rule; 3] {
    [
        Rule {
            label: "rcon: op Alpha @Alpha",
            filter: OP_ROW,
            why: OP_ORDER,
        },
        Rule {
            label: "Alpha: /fetchprofile name Notch @Alpha",
            filter: Filter::Lookup {
                kind: "name",
                id: NOTCH_ID,
                plank_refused: plank_was_refused("name", log),
            },
            why: LOOKUP_TIME,
        },
        Rule {
            label: "Alpha: /fetchprofile id 069a79f4-44e9-4726-a5be-fca90e38aaf5 @Alpha",
            filter: Filter::Lookup {
                kind: "id",
                id: NOTCH_ID,
                plank_refused: plank_was_refused("id", log),
            },
            why: LOOKUP_TIME,
        },
    ]
}

/// The profile both lookups ask for, as the session service writes its id.
const NOTCH_ID: &str = "069a79f444e94726a5befca90e38aaf5";
/// Why the lookup rows have a rule.
const LOOKUP_TIME: &str = "the profile holds the time of the service's answer, which signs it";

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn commands_2_differential() {
    log_to_stdout();
    let setup = Setup::default();
    let (paper_report, plank_report) = on_both(|kind| {
        let server = Server::start(kind, &setup);
        runtime().block_on(commands_2_script(&server))
    });
    let all = rows(&paper_report, &plank_report);
    for row in &all {
        println!(
            "{}\n  Paper: {}\n  Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    let log = FAILED_LOOKUPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    compare("commands_2_differential", &all, &[], &rules_2(&log));
}

// ---------------------------------------------------------------------------------------------
// Test: the commands-3 group (`loot`, `fillbiome`, the extended `/item` slots, and
// `/data merge` on an unreadable field) against Paper
// ---------------------------------------------------------------------------------------------

/// An inline loot table with one stone stack of three (deterministic).
const LOOT_INLINE: &str = "{pools:[{rolls:1,entries:[{type:\"minecraft:item\",name:\"minecraft:stone\",modifier:[{type:\"minecraft:set_count\",count:3}]}]}]}";

async fn commands_3_script(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha", "Bravo"]);
    s.join("Alpha").await;
    s.join("Bravo").await;
    s.rcon("op Alpha").await;
    s.quietly("tp Alpha 0 -60 0");
    s.quietly("tp Bravo 2 -60 0");
    s.quietly("fill -32 -61 -32 32 -61 32 minecraft:stone");
    s.quietly("summon minecraft:pig 6 -60 6 {UUID:[I;11,22,33,44],Tags:[\"lootpig\"],NoAI:1b}");
    s.quietly(
        "summon minecraft:pig 8 -60 6 {UUID:[I;55,66,77,88],Tags:[\"emptypig\"],NoAI:1b,DeathLootTable:\"minecraft:empty\"}",
    );
    s.quietly("summon minecraft:armor_stand 6 -60 8 {UUID:[I;99,111,122,133],Tags:[\"stand\"]}");
    s.quietly("setblock 9 -60 10 minecraft:stone");
    s.quietly(
        "summon minecraft:item_frame 10 -60 10 {UUID:[I;144,155,166,177],Tags:[\"frame\"],Facing:5b}",
    );
    s.quietly(
        "summon minecraft:chest_minecart 12 -60 6 {UUID:[I;188,199,211,222],Tags:[\"cart\"]}",
    );
    s.quietly(
        "summon minecraft:oak_chest_boat 14 -60 6 {UUID:[I;233,244,255,266],Tags:[\"boat\"]}",
    );
    s.quietly(
        "summon minecraft:donkey 16 -60 6 {UUID:[I;277,288,299,311],Tags:[\"donkey\"],NoAI:1b,ChestedHorse:1b}",
    );
    s.quietly(
        "summon minecraft:horse 18 -60 6 {UUID:[I;322,333,344,355],Tags:[\"horse\"],NoAI:1b}",
    );
    s.quietly(
        "summon minecraft:villager 20 -60 6 {UUID:[I;366,377,388,399],Tags:[\"vil\"],NoAI:1b}",
    );
    s.quietly(
        "summon minecraft:item 22 -60 6 {Tags:[\"dropitem\"],PickupDelay:32767,Item:{id:\"minecraft:apple\",count:2}}",
    );
    s.quietly("setblock 0 -60 10 minecraft:chest");
    s.quietly("setblock 3 -60 10 minecraft:barrel");
    s.quietly("setblock 0 -60 13 minecraft:stone");
    s.quietly("setblock 3 -60 13 minecraft:bedrock");
    s.quietly("scoreboard objectives add points dummy");
    s.settle().await;

    // `/loot`: give, its errors, and the result through `execute store`.
    s.run("Alpha", &format!("loot give @s loot {LOOT_INLINE}"))
        .await;
    s.run("Alpha", "loot give @s loot minecraft:empty").await;
    s.run("Alpha", "loot give @s loot minecraft:nope").await;
    s.run("Alpha", "loot give @s loot {pools:\"x\"}").await;
    s.run("Alpha", &format!("loot give @a loot {LOOT_INLINE}"))
        .await;
    s.run(
        "Alpha",
        &format!("loot give @e[type=minecraft:armor_stand,tag=stand] loot {LOOT_INLINE}"),
    )
    .await;
    s.run(
        "Alpha",
        &format!("execute store success score Alpha points run loot give @s loot {LOOT_INLINE}"),
    )
    .await;
    s.run("Alpha", "scoreboard players get Alpha points").await;
    s.run("Bravo", &format!("loot give @s loot {LOOT_INLINE}"))
        .await;

    // `/loot`: spawn, insert and both replaces.
    s.run(
        "Alpha",
        &format!("loot spawn 0.5 -59 0.5 loot {LOOT_INLINE}"),
    )
    .await;
    s.run("Alpha", &format!("loot insert 0 -60 10 loot {LOOT_INLINE}"))
        .await;
    s.run(
        "Alpha",
        &format!("loot replace block 0 -60 10 container.0 loot {LOOT_INLINE}"),
    )
    .await;
    s.run(
        "Alpha",
        &format!("loot replace block 0 -60 10 container.0 3 loot {LOOT_INLINE}"),
    )
    .await;
    s.run(
        "Alpha",
        &format!("loot replace block 3 -60 10 container.27 loot {LOOT_INLINE}"),
    )
    .await;
    // A run past the chest's last slot: vanilla's `setItem(27, ...)` throws, so the
    // command fails (`command.failed`) after setting slot 26; the RCON answer is the
    // failure text on both.
    s.rcon(&format!(
        "loot replace block 0 -60 10 container.26 5 loot {LOOT_INLINE}"
    ))
    .await;
    s.run("Alpha", &format!("loot insert 5 -60 10 loot {LOOT_INLINE}"))
        .await;
    s.run(
        "Alpha",
        &format!("loot replace entity @e[tag=lootpig,limit=1] weapon.mainhand loot {LOOT_INLINE}"),
    )
    .await;
    s.run(
        "Alpha",
        &format!("loot replace entity @e[tag=cart,limit=1] container.0 loot {LOOT_INLINE}"),
    )
    .await;
    s.run(
        "Alpha",
        &format!("loot replace entity @s weapon.* loot {LOOT_INLINE}"),
    )
    .await;

    // `/loot`: the kill, mine and fish sources.
    s.run("Alpha", "loot give @s kill @e[tag=emptypig,limit=1]")
        .await;
    s.run("Alpha", "loot give @s kill @e[tag=frame,limit=1]")
        .await;
    s.run_masked("Alpha", "loot give @s kill @e[tag=lootpig,limit=1]", true)
        .await;
    s.run("Alpha", "loot give @s mine 0 -60 13").await;
    s.run("Alpha", "loot give @s mine 3 -60 13").await;
    s.run(
        "Alpha",
        "loot give @s fish minecraft:gameplay/fishing 0 -60 0 minecraft:fishing_rod",
    )
    .await;
    s.rcon("loot give @s fish minecraft:gameplay/fishing 0 -60 0 mainhand")
        .await;

    // `/item` on the entities it used not to reach.
    s.run(
        "Alpha",
        "item replace entity @e[tag=stand,limit=1] weapon.mainhand with minecraft:diamond_sword",
    )
    .await;
    s.run(
        "Alpha",
        "item replace entity @e[tag=stand,limit=1] armor.chest with minecraft:stone",
    )
    .await;
    s.run(
        "Alpha",
        "item replace entity @e[tag=stand,limit=1] armor.chest with minecraft:iron_chestplate",
    )
    .await;
    s.run(
        "Alpha",
        "item replace entity @e[tag=frame,limit=1] contents with minecraft:apple 3",
    )
    .await;
    s.run(
        "Alpha",
        "item replace entity @e[tag=dropitem,limit=1] contents with minecraft:stick 5",
    )
    .await;
    s.run(
        "Alpha",
        "item replace entity @e[tag=boat,limit=1] container.0 with minecraft:apple 2",
    )
    .await;
    s.run(
        "Alpha",
        "item replace entity @e[tag=vil,limit=1] mob.inventory.0 with minecraft:bread 3",
    )
    .await;
    s.run(
        "Alpha",
        "item replace entity @e[tag=donkey,limit=1] horse.0 with minecraft:stick 7",
    )
    .await;
    s.run(
        "Alpha",
        "item replace entity @e[tag=horse,limit=1] horse.0 with minecraft:stick",
    )
    .await;
    s.run(
        "Alpha",
        "item replace entity @e[tag=donkey,limit=1] horse.chest with minecraft:stone",
    )
    .await;

    // `/data merge` on an unreadable field: dropped, not refused.
    s.run(
        "Alpha",
        "data merge entity @e[tag=lootpig,limit=1] {Health:\"bad\"}",
    )
    .await;

    // `/fillbiome` with its resend and readbacks.
    s.run("Alpha", "fillbiome 0 -60 0 3 -57 3 minecraft:desert")
        .await;
    s.run(
        "Alpha",
        "execute if biome 0 -60 0 minecraft:desert run say cell-desert",
    )
    .await;
    s.run(
        "Alpha",
        "execute unless biome 0 -60 0 minecraft:desert run say not-desert",
    )
    .await;
    s.run("Alpha", "fillbiome 0 -60 0 3 -57 3 minecraft:desert")
        .await;
    s.run(
        "Alpha",
        "fillbiome 0 -60 0 3 -57 3 minecraft:jungle replace minecraft:desert",
    )
    .await;
    s.run("Alpha", "fillbiome 0 -64 0 31 0 31 minecraft:desert")
        .await;
    s.run(
        "Alpha",
        "fillbiome 1000 -60 1000 1003 -57 1003 minecraft:desert",
    )
    .await;
    s.run("Alpha", "fillbiome 0 -60 0 3 -57 3 minecraft:nope")
        .await;
    s.run("Bravo", "fillbiome 0 -60 0 3 -57 3 minecraft:desert")
        .await;

    // Suggestions: the loot tables, the single slots, the biomes.
    s.suggest("Alpha", "/loot give @s loot minecraft:chests/simple_")
        .await;
    s.suggest("Alpha", "/loot replace entity @s ").await;
    s.suggest("Alpha", "/fillbiome 0 -60 0 3 -57 3 minecraft:des")
        .await;
    s.finish().await
}

/// Narrow exceptions of [`commands_3_differential`].
const RULES_3: &[Rule] = &[
    Rule {
        label: "Alpha: /loot give @s loot {pools:\"x\"} @Alpha",
        filter: Filter::Fragment {
            paper: "with: [\"Not a list: \\\"x\\\"\"]",
            plank: "with: [\"pools: expected a list\"]",
        },
        why: "known-differences: `Error text of an inline loot table`",
    },
    Rule {
        label: "rcon: op Alpha @Alpha",
        filter: OP_ROW,
        why: OP_ORDER,
    },
    Rule {
        label: "Alpha: /loot give @s fish minecraft:gameplay/fishing 0 -60 0 minecraft:fishing_rod @Alpha",
        filter: Filter::ArgsOf("commands.drop.success.single"),
        why: "the fished item is a random draw on both servers",
    },
];

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn commands_3_differential() {
    log_to_stdout();
    let setup = Setup::default();
    let (paper_report, plank_report) = on_both(|kind| {
        let server = Server::start(kind, &setup);
        runtime().block_on(commands_3_script(&server))
    });
    let all = rows(&paper_report, &plank_report);
    for row in &all {
        println!(
            "{}\n  Paper: {}\n  Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    compare("commands_3_differential", &all, &[], RULES_3);
}

// ---------------------------------------------------------------------------------------------
// Test: `/fillbiome` fills, is read back over the wire and through `/execute`, and is
// still there after a clean restart on the same world (Plank only, both versions)
// ---------------------------------------------------------------------------------------------

fn start_fillbiome_plank(world: TempWorld, version: plank_data::GameVersion) -> PlankUnderTest {
    let mut settings = reference_settings();
    settings.view_distance = VIEW_DISTANCE;
    settings.simulation_distance = VIEW_DISTANCE;
    let config = reference_world(world.path());
    let mut plank_config = PlankConfig::default();
    plank_config.world.game_version = version;
    let mut launch = launch_config_with(&world, settings, config, None, plank_config).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    start_plank_launch(world, launch).unwrap()
}

/// The entries and indirect-palette width of one section biome container of `version`.
fn biome_shape(version: plank_data::GameVersion) -> (usize, u8) {
    match version {
        plank_data::GameVersion::V26_3 => (64, 3),
        plank_data::GameVersion::V26_4 => (4096, 8),
    }
}

/// One paletted container's values, read off the wire (`chunk_packet`'s test reader).
fn read_container_values(data: &mut &[u8], entries: usize, indirect_max: u8) -> Vec<u32> {
    let bits = u8::decode(data).unwrap();
    if bits == 0 {
        let value = u32::try_from(VarInt::decode(data).unwrap().0).unwrap();
        return vec![value; entries];
    }
    let palette: Vec<u32> = if bits <= indirect_max {
        let len = usize::try_from(VarInt::decode(data).unwrap().0).unwrap();
        (0..len)
            .map(|_| u32::try_from(VarInt::decode(data).unwrap().0).unwrap())
            .collect()
    } else {
        Vec::new()
    };
    let per_word = 64 / usize::from(bits);
    let words = entries.div_ceil(per_word);
    let packed: Vec<u64> = (0..words).map(|_| u64::decode(data).unwrap()).collect();
    let mask = (1u64 << bits) - 1;
    (0..entries)
        .map(|i| {
            let raw = u32::try_from(
                (packed[i / per_word] >> ((i % per_word) * usize::from(bits))) & mask,
            )
            .unwrap();
            palette
                .get(usize::try_from(raw).unwrap())
                .copied()
                .unwrap_or(raw)
        })
        .collect()
}

/// The entry of `pos` in its section's biome container of `version`.
fn biome_entry(version: plank_data::GameVersion, pos: BlockPos) -> usize {
    match version {
        plank_data::GameVersion::V26_3 => {
            let (cx, cy, cz) = (
                usize::try_from((pos.x >> 2) & 3).unwrap_or(0),
                usize::try_from((pos.y >> 2) & 3).unwrap_or(0),
                usize::try_from((pos.z >> 2) & 3).unwrap_or(0),
            );
            (cy << 4) | (cz << 2) | cx
        }
        plank_data::GameVersion::V26_4 => {
            let (x, y, z) = (
                usize::try_from(pos.x & 15).unwrap_or(0),
                usize::try_from(pos.y & 15).unwrap_or(0),
                usize::try_from(pos.z & 15).unwrap_or(0),
            );
            (y << 8) | (z << 4) | x
        }
    }
}

/// The sections of a `level_chunk_with_light` body: block values skipped, biome values kept.
fn chunk_section_biomes(sections: &[u8], version: plank_data::GameVersion) -> Vec<Vec<u32>> {
    let (entries, indirect_max) = biome_shape(version);
    let mut data = sections;
    let mut out = Vec::new();
    while !data.is_empty() {
        data = &data[4.min(data.len())..];
        let _ = read_container_values(&mut data, 4096, 8);
        out.push(read_container_values(&mut data, entries, indirect_max));
    }
    out
}

fn desert_id(version: plank_data::GameVersion) -> u32 {
    plank_data::registry::synced_registry_for(version, "minecraft:worldgen/biome")
        .and_then(|registry| registry.id_of("minecraft:desert"))
        .expect("desert in both versions")
}

async fn join_fillbiome_client(addr: SocketAddr, version: plank_data::GameVersion) -> Session {
    let options = LoginOptions::for_version(addr, version);
    let mut session = Session::join_with_login(addr, "Alpha", KnownPacks::Echo, &options)
        .await
        .expect("join the fillbiome server");
    session.wait_ready().await.expect("ready");
    let arrived = session
        .pump_until(Duration::from_secs(30), &mut |trace| {
            trace
                .packets
                .iter()
                .any(|p| p.name_for(version) == "minecraft:level_chunk_with_light")
        })
        .await
        .expect("pump until the first chunk");
    assert!(arrived, "a level chunk arrived ({version})");
    session
}

/// `/execute if biome` readback through the client's own say, deep inside the filled region
/// (the 26.3 zoom reads a neighbouring cell at the region's corner).
async fn assert_biome_readback(session: &mut Session, version: plank_data::GameVersion) {
    session
        .send_command("execute if biome 6 -58 6 minecraft:desert run say biome-found")
        .await
        .expect("send the readback");
    let found = session
        .pump_until(Duration::from_secs(10), &mut |trace| {
            trace
                .packets
                .iter()
                .any(|p| p.body.windows(11).any(|w| w == b"biome-found"))
        })
        .await
        .expect("pump for the readback");
    assert!(found, "execute if biome reads desert back ({version})");
}

async fn fillbiome_phase(plank: &PlankUnderTest, version: plank_data::GameVersion, fill: bool) {
    let target = BlockPos::new(6, -58, 6);
    let entry = biome_entry(version, target);
    let section_index = usize::try_from(target.y.div_euclid(16) + 4).unwrap_or(0);
    let addr = plank.local_addr();
    let mut rcon = RconTarget::new(
        plank.rcon_addr().expect("rcon bound"),
        THROWAWAY_RCON_PASSWORD,
    )
    .wait_ready(Duration::from_secs(60))
    .unwrap();
    let mut session = join_fillbiome_client(addr, version).await;
    rcon.command("op Alpha").unwrap();
    session.pump_for(Duration::from_millis(500)).await.unwrap();
    if fill {
        let answer = rcon
            .command("fillbiome 0 -60 0 11 -49 11 minecraft:desert")
            .unwrap();
        println!("[{version}] fillbiome answer: {answer}");
        assert_biome_readback(&mut session, version).await;
        // The resend on the wire carries the desert cells.
        session.pump_for(Duration::from_millis(1000)).await.unwrap();
        let resend = session
            .trace()
            .packets
            .iter()
            .rev()
            .find(|p| p.name_for(version) == "minecraft:chunks_biomes")
            .expect("a chunks_biomes resend");
        let packet: ChunksBiomes = decode_exact(&resend.body).expect("decode the resend");
        assert_eq!(packet.chunks.len(), 1, "{version}");
        assert_eq!(packet.chunks[0].pos, plank_types::ChunkPos::new(0, 0));
        let (entries, indirect_max) = biome_shape(version);
        let mut data = packet.chunks[0].buffer.0.as_slice();
        let mut sections = Vec::new();
        while !data.is_empty() {
            sections.push(read_container_values(&mut data, entries, indirect_max));
        }
        assert_eq!(
            sections[section_index][entry],
            desert_id(version),
            "the resent biome at {target} ({version})"
        );
    } else {
        // After the restart the saved chunk data itself carries the fill.
        let chunk_packet = session
            .trace()
            .packets
            .iter()
            .filter(|p| p.name_for(version) == "minecraft:level_chunk_with_light")
            .find_map(|p| {
                let packet: LevelChunkWithLight = decode_exact(&p.body).ok()?;
                (packet.x == 0 && packet.z == 0).then_some(packet)
            })
            .expect("the level chunk of (0, 0) after the restart");
        let sections = chunk_section_biomes(&chunk_packet.chunk.sections.0, version);
        assert_eq!(
            sections[section_index][entry],
            desert_id(version),
            "the saved chunk data at {target} ({version})"
        );
        assert_biome_readback(&mut session, version).await;
    }
    session.disconnect().await.unwrap();
}

fn fillbiome_restart(version: plank_data::GameVersion) {
    let world = TempWorld::empty().unwrap();
    let plank = start_fillbiome_plank(world, version);
    runtime().block_on(fillbiome_phase(&plank, version, true));
    let world = plank.shutdown();
    let plank = start_fillbiome_plank(world, version);
    runtime().block_on(fillbiome_phase(&plank, version, false));
    plank.shutdown();
}

#[test]
#[ignore = "differential: needs Docker (an in-process Plank)"]
fn fillbiome_restart_26_3() {
    // One version per test binary: a process installs one server version, so the 26.4
    // half of this pair lives in differential_26_4.
    log_to_stdout();
    fillbiome_restart(plank_data::GameVersion::V26_3);
}
// Test 5: the scoreboard and map-maker commands against Paper (package scoreboard-2)
// ---------------------------------------------------------------------------------------------

const NETHER_SETBLOCK: &str =
    "execute positioned 72 100 72 in minecraft:the_nether run setblock ~ ~ ~ minecraft:stone";

/// Conditions run from the overworld: each of them answers differently when it is tested in
/// the overworld instead (nothing is set there, its biomes are not the nether's, and the
/// chunk at 72 72 is loaded in the nether only).
const NETHER_CONDITIONS: [&str; 5] = [
    "execute in minecraft:the_nether if block 9 100 9 minecraft:stone run say scaled-in",
    "execute in minecraft:the_nether if block 72 100 72 minecraft:stone run say scaled-not",
    "execute in minecraft:the_nether unless block 9 100 9 minecraft:air run say nether-not-air",
    "execute in minecraft:the_nether if biome 9 100 9 #minecraft:is_nether run say nether-biome",
    "execute in minecraft:the_nether if loaded 72 100 72 run say nether-loaded",
];

/// Sets a block at `pos` in the nether until the server says it did: the forced chunk is
/// loaded then.
async fn wait_for_nether_chunk(s: &mut Script<'_>, pos: &str) {
    let command = format!("execute in minecraft:the_nether run setblock {pos} minecraft:glowstone");
    let deadline = tokio::time::Instant::now() + NETHER_WAIT;
    loop {
        let answer = s.quietly(&command);
        if answer.contains("Changed the block") {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "loading the nether chunk at {pos}: {answer:?} after {NETHER_WAIT:?}"
        );
        s.session("Alpha")
            .pump_for(Duration::from_millis(200))
            .await
            .unwrap();
    }
}

/// One script for the scoreboard package: selector filters, score holders over every entity,
/// stored results, trigger, components, criteria, relations, dimension scaling, eye heights
/// and the failing-modifier store probes. Answers stored through `execute store ... storage`
/// are read back with `data get` so the values themselves are compared.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the Alpha UUID words are the four signed chunks of the value"
)]
async fn scoreboard_script(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha", "Bravo"]);
    s.join("Alpha").await;
    s.join("Bravo").await;
    // Clear a pocket at the spawn and floor it with stone, so both players stand on the
    // surface instead of suffocating inside the flat world's top blocks.
    s.quietly("fill -2 -60 -2 2 -59 2 minecraft:air");
    s.quietly("fill -2 -61 -2 2 -61 2 minecraft:stone");
    for command in [
        "scoreboard objectives add points dummy",
        "scoreboard objectives add stage dummy",
        "scoreboard objectives add menu trigger",
        "scoreboard objectives add deaths deathCount",
        "scoreboard objectives add kills totalKillCount",
        "scoreboard objectives add pk playerKillCount",
        "scoreboard objectives add hp health",
        "scoreboard objectives add redkills teamkill.red",
        "scoreboard objectives add kbtd killedByTeam.blue",
        "team add red",
        "team modify red color red",
        "team add blue",
        "team modify blue color blue",
        "team join red Alpha",
        "team join blue Bravo",
        "scoreboard players set Alpha stage 3",
        "scoreboard players set Alpha points 5",
        "bossbar add test:bar Test",
        "summon minecraft:armor_stand 0 -60 0 {Tags:[\"timer\"]}",
        "data modify storage test:store msg set value \"hello\"",
    ] {
        s.quietly(command);
    }
    // Selector filters over teams, scores, NBT and advancements.
    for command in [
        "execute as @a[team=red] run say team-red",
        "execute as @a[team=!red] run say team-notred",
        "execute as @a[scores={stage=3}] run say stage3",
        "execute as @a[scores={stage=5}] run say stage5",
        "execute as @e[type=minecraft:armor_stand,scores={stage=3}] run say stand3",
        "scoreboard players set @e[type=minecraft:armor_stand] stage 3",
        "execute as @e[type=minecraft:armor_stand,scores={stage=3}] run say stand3",
        "execute as @e[nbt={OnGround:1b}] run say grounded",
        "execute as @a[advancements={minecraft:story/root=false}] run say notrooted",
        "execute as @a[advancements={minecraft:story/root=true}] run say rooted",
    ] {
        s.rcon(command).await;
    }
    // Score holders: entities by selector and @s, fake players, the tracked wildcard.
    s.rcon("execute as @e[type=minecraft:armor_stand] run scoreboard players set @s points 7")
        .await;
    s.rcon("execute store result storage test:store got int 1 run scoreboard players get @e[type=minecraft:armor_stand,limit=1] points")
        .await;
    s.rcon("data get storage test:store got").await;
    s.rcon("execute store result storage test:store hp int 1 run scoreboard players get Bravo hp")
        .await;
    s.rcon("data get storage test:store hp").await;
    s.rcon("scoreboard players set #counter points 11").await;
    s.rcon("scoreboard players reset *").await;
    s.rcon("execute store result storage test:store got int 1 run scoreboard players get #counter points")
        .await;
    s.rcon("data get storage test:store got").await;
    // Stored results: get, set, add, remove, operation and the boss bar.
    s.quietly("scoreboard players set Alpha points 5");
    s.quietly("scoreboard players set Bravo points 9");
    for command in [
        "execute store result storage test:store r int 1 run scoreboard players get Alpha points",
        "data get storage test:store r",
        "execute store result storage test:store r int 1 run scoreboard players set @a points 7",
        "data get storage test:store r",
        "execute store result storage test:store r int 1 run scoreboard players add Alpha points 3",
        "data get storage test:store r",
        "execute store result storage test:store r int 1 run scoreboard players remove Alpha points 4",
        "data get storage test:store r",
        "execute store result storage test:store r int 1 run scoreboard players operation Alpha points = Bravo points",
        "data get storage test:store r",
        "bossbar set test:bar value 42",
        "execute store result storage test:store r int 1 run bossbar get test:bar value",
        "data get storage test:store r",
        "execute store result storage test:store r int 1 run bossbar get test:bar max",
        "data get storage test:store r",
        "execute store result storage test:store r int 1 run bossbar get test:bar visible",
        "data get storage test:store r",
        "execute store result storage test:store r int 1 run bossbar get test:bar players",
        "data get storage test:store r",
        "execute store result storage test:store r int 1 run bossbar set test:bar value 9",
        "data get storage test:store r",
        "execute store result storage test:store r int 1 run bossbar set test:bar max 33",
        "data get storage test:store r",
        "execute store result storage test:store r int 1 run bossbar set test:bar players Alpha",
        "data get storage test:store r",
        "bossbar get test:bar players",
    ] {
        s.rcon(command).await;
    }
    // Score packets keep the per-score display name and number format.
    for command in [
        "scoreboard players display name Alpha points {\"text\":\"Al\"}",
        "scoreboard players display numberformat Alpha points fixed {\"text\":\"pts\"}",
        "scoreboard players set Alpha points 8",
        "execute store result score Alpha points run setblock 1 -60 1 minecraft:stone",
    ] {
        s.rcon(command).await;
    }
    // Trigger: unprimed, enable, add 1, add, set.
    for command in [
        "execute as Alpha run trigger menu",
        "scoreboard players enable Alpha menu",
        "execute as Alpha run trigger menu",
        "execute store result storage test:store r int 1 run scoreboard players get Alpha menu",
        "data get storage test:store r",
        "execute as Alpha run trigger menu",
        "scoreboard players enable Alpha menu",
        "execute as Alpha run trigger menu add 4",
        "execute store result storage test:store r int 1 run scoreboard players get Alpha menu",
        "data get storage test:store r",
    ] {
        s.rcon(command).await;
    }
    // Text components: score, nbt, keybind, object and selector, plus /say over entities.
    s.quietly("summon minecraft:villager 2 -60 0");
    s.quietly("setblock 4 -60 4 minecraft:command_block");
    s.quietly("data merge block 4 -60 4 {Command:\"block-words\",Words:[\"one\",\"two\"]}");
    for command in [
        "tellraw @a {\"score\":{\"name\":\"Alpha\",\"objective\":\"points\"}}",
        "execute as Alpha run tellraw @s {\"score\":{\"name\":\"@s\",\"objective\":\"points\"}}",
        "tellraw @a {\"nbt\":\"msg\",\"storage\":\"test:store\"}",
        // An nbt component with a block source reads the block entity's data.
        "tellraw @a {\"nbt\":\"Command\",\"block\":\"4 -60 4\"}",
        "tellraw @a {\"keybind\":\"key.jump\"}",
        "tellraw @a {\"object\":\"atlas\",\"sprite\":\"minecraft:stone\"}",
        "tellraw @a {\"selector\":\"@e[type=minecraft:villager]\"}",
        "say @e[type=minecraft:villager] hello",
    ] {
        s.rcon(command).await;
    }
    // Relations: owner (wolf only), origin (the arrow), attacker (the zombie both ways).
    let alpha_words = {
        let uuid = offline_uuid("Alpha");
        let value = uuid.as_u128();
        format!(
            "[I;{},{},{},{}]",
            (value >> 96) as i32,
            (value >> 64) as i32,
            (value >> 32) as i32,
            value as i32
        )
    };
    s.quietly(&format!(
        "summon minecraft:wolf 3 -60 0 {{Owner:{alpha_words},NoAI:1b}}"
    ));
    s.quietly(&format!(
        "summon minecraft:pig 4 -60 0 {{Owner:{alpha_words},NoAI:1b}}"
    ));
    s.quietly(&format!(
        "summon minecraft:arrow 5 -60 0 {{Owner:{alpha_words}}}"
    ));
    s.quietly("summon minecraft:husk 6 -60 0 {NoAI:1b}");
    s.quietly(&format!(
        "summon minecraft:camel 7 -60 0 {{Owner:{alpha_words},NoAI:1b}}"
    ));
    for command in [
        "execute as @e[type=minecraft:wolf] on owner run scoreboard players set @s points 3",
        "execute as @e[type=minecraft:pig] on owner run scoreboard players set @s points 9",
        "execute as @e[type=minecraft:camel] on owner run scoreboard players set @s points 21",
        "execute store result storage test:store r int 1 run scoreboard players get Alpha points",
        "data get storage test:store r",
        "execute as @e[type=minecraft:arrow] on origin run scoreboard players set @s points 4",
        "damage @e[type=minecraft:husk,limit=1] 1 minecraft:generic by Alpha",
        "execute as @e[type=minecraft:husk,limit=1] on attacker run scoreboard players set @s points 5",
    ] {
        s.rcon(command).await;
    }
    // No settle between the hurt and the relation: vanilla forgets the attacker after
    // 100 ticks, and a settle can straddle that boundary.
    s.quietly("damage Alpha 1 minecraft:generic by @e[type=minecraft:husk,limit=1]");
    for command in ["execute as Alpha on attacker run scoreboard players set @s points 6"] {
        s.rcon(command).await;
    }
    // Dimension scaling: the position is scaled into the nether, and the conditions after
    // `in` are tested there. y = 100 is inside the nether's height.
    s.quietly("execute in minecraft:the_nether run forceload add 9 9");
    s.quietly("execute in minecraft:the_nether run forceload add 72 72");
    // One block in each of the two chunks, away from the positions tested below.
    for probe in ["10 100 10", "73 100 73"] {
        wait_for_nether_chunk(&mut s, probe).await;
    }
    let answer = s.rcon(NETHER_SETBLOCK).await;
    assert!(
        answer.contains("Changed the block"),
        "setblock in the nether answered {answer:?}"
    );
    for command in NETHER_CONDITIONS {
        s.rcon(command).await;
    }
    assert!(
        s.report.rows.iter().any(|(label, value)| {
            label.contains("say scaled-in @Alpha") && value.contains("scaled-in")
        }),
        "the condition in the nether did not say scaled-in"
    );
    // Eye heights.
    for command in [
        "summon minecraft:armor_stand 10 -59.7 10 {Tags:[\"eyes\"]}",
        "execute as @e[tag=eyes] at @s anchored eyes run setblock ^ ^ ^ minecraft:stone",
        "execute if block 10 -58 10 minecraft:stone run say stand-eyes",
        "execute as @e[tag=eyes] at @s anchored feet run setblock ^ ^ ^ minecraft:dirt",
        "execute if block 10 -60 10 minecraft:dirt run say stand-feet",
        // A baby zombie's eyes (0.775) from y=-59.7 reach block -59, not the
        // adult zombie's -58.
        "summon minecraft:zombie 12 -59.7 12 {IsBaby:1b,NoAI:1b,Tags:[\"babyeyes\"]}",
        "execute as @e[tag=babyeyes] at @s anchored eyes run setblock ^ ^ ^ minecraft:stone",
        "execute if block 12 -59 12 minecraft:stone run say baby-eyes",
        "execute if block 12 -58 12 minecraft:stone run say baby-not-up",
    ] {
        s.rcon(command).await;
    }
    // A sneaking player's eyes (1.27) from the slab top (-60.5) reach block -60,
    // where the standing player's (1.62) reach -59.
    s.quietly("fill 20 -62 20 20 -61 20 minecraft:stone");
    s.quietly("setblock 20 -61 20 minecraft:stone_slab");
    s.quietly("tp Alpha 20.5 -60.5 20.5 0 0");
    for command in [
        "execute as Alpha at @s anchored eyes run setblock ^ ^ ^ minecraft:stone",
        "execute if block 20 -59 20 minecraft:stone run say player-stand-eyes",
    ] {
        s.rcon(command).await;
    }
    s.quietly("setblock 20 -59 20 minecraft:air");
    s.quietly("setblock 20 -60 20 minecraft:air");
    s.session("Alpha")
        .send(&PlayerInput {
            flags: input_flags::SHIFT,
        })
        .await
        .unwrap();
    s.settle().await;
    for command in [
        "execute as Alpha at @s anchored eyes run setblock ^ ^ ^ minecraft:stone",
        "execute if block 20 -60 20 minecraft:stone run say player-sneak-eyes",
        "execute if block 20 -59 20 minecraft:stone run say player-sneak-not-up",
    ] {
        s.rcon(command).await;
    }
    s.session("Alpha")
        .send(&PlayerInput { flags: 0 })
        .await
        .unwrap();
    s.settle().await;
    // Criteria: read-only refusal, then a death: deathCount, kills, player kills, team kills.
    // The health read below must not depend on how many game ticks ran while the eye
    // stones suffocated Alpha (that count is wall-clock on both servers): clear the
    // stones, stand him back on the flat floor, let the heal tick and settle, then
    // read the whole 20 both servers hold at that tick.
    s.quietly("setblock 20 -59 20 minecraft:air");
    s.quietly("setblock 20 -60 20 minecraft:air");
    s.quietly("tp Alpha 0.5 -60 0.5");
    s.settle().await;
    s.quietly("effect give @a minecraft:instant_health 1 10");
    s.settle().await;
    s.rcon("scoreboard players set Alpha hp 3").await;
    s.rcon("execute store result score Alpha hp run setblock 2 -60 2 minecraft:stone")
        .await;
    s.rcon("execute store result storage test:store r int 1 run scoreboard players get Alpha hp")
        .await;
    s.rcon("data get storage test:store r").await;
    s.rcon("damage Alpha 9999 minecraft:generic by Bravo").await;
    for (objective, holder) in [
        ("deaths", "Alpha"),
        ("kills", "Bravo"),
        ("pk", "Bravo"),
        ("redkills", "Bravo"),
        ("kbtd", "Alpha"),
        ("hp", "Alpha"),
    ] {
        if objective == "hp" {
            // Alpha's respawn fall makes his health 14 or 15 by the tick it lands
            // on; heal him so the criteria value read below is a whole 20 on both.
            s.quietly("effect give Alpha minecraft:instant_health 1 10");
            s.rcon("scoreboard players get Alpha deaths").await;
        }
        s.rcon(&format!(
            "execute store result storage test:store r int 1 run scoreboard players get {holder} {objective}"
        ))
        .await;
        s.rcon("data get storage test:store r").await;
    }
    // Failing forked modifiers around a store: what does the stored score become?
    for command in [
        "scoreboard players set #a points 5",
        "execute store success score #a points run execute if score Alpha badobj matches 1 run setblock 0 -60 0 minecraft:stone",
        "execute store result storage test:store r int 1 run scoreboard players get #a points",
        "data get storage test:store r",
        "scoreboard players set #a points 5",
        "execute store result score #a points run execute if score Alpha badobj matches 1 run setblock 0 -60 0 minecraft:stone",
        "execute store result storage test:store r int 1 run scoreboard players get #a points",
        "data get storage test:store r",
        "scoreboard players set #a points 5",
        "execute store success score #a points run execute as @e[name=NoSuchEntityXYZ] run setblock 0 -60 0 minecraft:stone",
        "execute store result storage test:store r int 1 run scoreboard players get #a points",
        "data get storage test:store r",
        "scoreboard players set #a points 5",
        "execute store success score #a points in minecraft:nowhere run setblock 0 -60 0 minecraft:stone",
        "execute store result storage test:store r int 1 run scoreboard players get #a points",
        "data get storage test:store r",
        "scoreboard players set #a points 5",
        "execute store success score #a points run execute as @a run execute if score Alpha badobj matches 1 run setblock 0 -60 0 minecraft:stone",
        "execute store result storage test:store r int 1 run scoreboard players get #a points",
        "data get storage test:store r",
        "scoreboard players set #a points 5",
        "execute in minecraft:nowhere store success score #a points run setblock 0 -60 0 minecraft:stone",
        "execute store result storage test:store r int 1 run scoreboard players get #a points",
        "data get storage test:store r",
    ] {
        s.rcon(command).await;
    }
    s.finish().await
}

/// The rows of [`scoreboard_differential`] next to which swings, waypoint remakes and mob
/// messages arrive: [`gather_late_lines`] compares those lines apart from the row.
const LATE_ROWS_SB: &[&str] = &[
    "rcon: execute as Alpha on attacker run scoreboard players set @s points 6 @Alpha",
    "rcon: execute as Alpha on attacker run scoreboard players set @s points 6 @Bravo",
    "rcon: execute store result storage test:store r int 1 run scoreboard players get Alpha deaths @Alpha",
    "rcon: execute store result storage test:store r int 1 run scoreboard players get Alpha deaths @Bravo",
    "rcon: data get storage test:store r @Alpha #16",
    "rcon: data get storage test:store r @Bravo #16",
    "rcon: execute store result storage test:store r int 1 run scoreboard players get Bravo kills @Alpha",
    "rcon: execute store result storage test:store r int 1 run scoreboard players get Bravo kills @Bravo",
    "rcon: execute positioned 72 100 72 in minecraft:the_nether run setblock ~ ~ ~ minecraft:stone @Alpha",
    "rcon: execute positioned 72 100 72 in minecraft:the_nether run setblock ~ ~ ~ minecraft:stone @Bravo",
    "rcon: execute in minecraft:the_nether if block 9 100 9 minecraft:stone run say scaled-in @Alpha",
    "rcon: execute in minecraft:the_nether if block 9 100 9 minecraft:stone run say scaled-in @Bravo",
    "rcon: execute store result score #a points run execute if score Alpha badobj matches 1 run setblock 0 -60 0 minecraft:stone @Alpha",
];

/// The rows whose locator bar packets [`locator_bar_apart`] takes into rows of their own.
const RESPAWN_ROWS: [&str; 2] = [
    "rcon: damage Alpha 9999 minecraft:generic by Bravo @Alpha",
    "rcon: damage Alpha 9999 minecraft:generic by Bravo @Bravo",
];

/// Moves the `waypoint` lines of the [`RESPAWN_ROWS`] out of them, into a
/// `(locator bar)` row each, so that only those lines can be pinned.
fn locator_bar_apart(all: Vec<Row>) -> Vec<Row> {
    let split = |value: &str| {
        let (waypoints, others): (Vec<&str>, Vec<&str>) = value
            .split(" | ")
            .partition(|line| line.starts_with("waypoint "));
        (waypoints.join(" | "), others.join(" | "))
    };
    let mut out = Vec::new();
    for row in all {
        if !RESPAWN_ROWS.contains(&row.label.as_str()) {
            out.push(row);
            continue;
        }
        let (paper_bar, paper) = split(&row.paper);
        let (plank_bar, plank) = split(&row.plank);
        out.push(Row {
            label: format!("{} (locator bar)", row.label),
            paper: paper_bar,
            plank: plank_bar,
        });
        out.push(Row {
            label: row.label,
            paper,
            plank,
        });
    }
    out
}

/// Narrow exceptions of [`scoreboard_differential`].
const RULES_SB: &[Rule] = &[
    Rule {
        label: "rcon: execute as @a[advancements={minecraft:story/root=false}] run say notrooted @Alpha",
        filter: NOTROOTED,
        why: NOTROOTED_WHY,
    },
    Rule {
        label: "rcon: execute as @a[advancements={minecraft:story/root=false}] run say notrooted @Bravo",
        filter: NOTROOTED,
        why: NOTROOTED_WHY,
    },
    Rule {
        label: "rcon: execute as @a[team=red] run say team-red @Alpha",
        filter: TEAMS_ADDED,
        why: TEAM_WHY,
    },
    Rule {
        label: "rcon: execute as @a[team=red] run say team-red @Bravo",
        filter: TEAMS_ADDED,
        why: TEAM_WHY,
    },
    Rule {
        label: "rcon: execute as @e[nbt={OnGround:1b}] run say grounded @Alpha",
        filter: GROUNDED,
        why: GROUNDED_WHY,
    },
    Rule {
        label: "rcon: execute as @e[nbt={OnGround:1b}] run say grounded @Bravo",
        filter: GROUNDED,
        why: GROUNDED_WHY,
    },
    Rule {
        label: "rcon: execute as Alpha at @s anchored eyes run setblock ^ ^ ^ minecraft:stone @Bravo",
        filter: Filter::PaperOnly {
            lines: &[&["waypoint Untrack Uuid(d4f0704a-3a4c-3f30-80e5-695c1cf28fe2)"]],
            unordered: false,
        },
        why: "known-differences: `Locator bar after a teleport onto a slab`",
    },
];

/// The `/say` of the two grounded players and of the armor stand: the players' messages are
/// decorated and posted as `notrooted`'s are ([`NOTROOTED`]), so their order is free.
const GROUNDED: Filter = Filter::SayOrder {
    text: "grounded",
    count: 3,
};
const GROUNDED_WHY: &str = "Paper posts each decorated `/say` when it is ready: any order";

/// The two players `execute as @a` runs `/say` as. Paper decorates each message on its chat
/// threads (`ImprovedChatDecorator.decorate`, `supplyAsync` on `MinecraftServer.chatExecutor`)
/// and each player's message chain posts it when it is ready
/// (`MessageArgument.resolveDisguisedMessage`), so either line may come first.
const NOTROOTED: Filter = Filter::SayOrder {
    text: "notrooted",
    count: 2,
};
const NOTROOTED_WHY: &str = "Paper posts each decorated `/say` when it is ready: either order";

/// Paper and Plank differences of [`scoreboard_differential`].
const KNOWN_SB: &[Known] = &[
    Known {
        label: "rcon: damage Alpha 9999 minecraft:generic by Bravo @Alpha (locator bar)",
        paper: Expect::Is(
            "waypoint Untrack Uuid(2c529f98-76bc-3d80-aef8-9634b44aee4b) style minecraft:default color None data Empty | waypoint Track Uuid(2c529f98-76bc-3d80-aef8-9634b44aee4b) style minecraft:default color Some(5592575) data Chunk { x: 0, z: 0 }",
        ),
        plank: Expect::Is(
            "waypoint Track Uuid(2c529f98-76bc-3d80-aef8-9634b44aee4b) style minecraft:default color Some(5592575) data Chunk { x: 0, z: 0 }",
        ),
        why: "known-differences: `Locator bar around a respawn`",
    },
    Known {
        label: "rcon: damage Alpha 9999 minecraft:generic by Bravo @Bravo (locator bar)",
        paper: Expect::Is(
            "waypoint Untrack Uuid(d4f0704a-3a4c-3f30-80e5-695c1cf28fe2) style minecraft:default color None data Empty | waypoint Track Uuid(d4f0704a-3a4c-3f30-80e5-695c1cf28fe2) style minecraft:default color Some(16733525) data Vec3i { x: 0, y: -60, z: 0 } | waypoint Track Uuid(d4f0704a-3a4c-3f30-80e5-695c1cf28fe2) style minecraft:default color Some(16733525) data Vec3i { x: 0, y: -60, z: 0 } | waypoint Track Uuid(d4f0704a-3a4c-3f30-80e5-695c1cf28fe2) style minecraft:default color Some(16733525) data Vec3i { x: 0, y: -60, z: 0 }",
        ),
        plank: Expect::Is(
            "waypoint Untrack Uuid(d4f0704a-3a4c-3f30-80e5-695c1cf28fe2) style minecraft:default color None data Empty | waypoint Track Uuid(d4f0704a-3a4c-3f30-80e5-695c1cf28fe2) style minecraft:default color Some(16733525) data Vec3i { x: 0, y: -60, z: 0 }",
        ),
        why: "known-differences: `Locator bar around a respawn`",
    },
];

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn scoreboard_differential() {
    log_to_stdout();
    let setup = Setup {
        dimensions: true,
        ..Setup::default()
    };
    let (paper_report, plank_report) = on_both(|kind| {
        let server = Server::start(kind, &setup);
        let mut report = runtime().block_on(scoreboard_script(&server));
        gather_late_lines(&mut report, LATE_ROWS_SB, &["Alpha", "Bravo"]);
        report
    });
    let all = rows(&paper_report, &plank_report);
    for row in &all {
        println!(
            "{}\n  Paper: {}\n  Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    compare(
        "scoreboard_differential",
        &locator_bar_apart(all),
        KNOWN_SB,
        RULES_SB,
    );
}

/// The chat lines Alpha received since `mark`, as one row.
fn chat_row(s: &mut Script<'_>, label: String, mark: usize) {
    let lines: Vec<String> = events(s.session("Alpha").trace(), mark)
        .into_iter()
        .filter(|line| {
            ["system", "player_chat", "disguised_chat"]
                .iter()
                .any(|kind| line.starts_with(kind))
        })
        .collect();
    s.report.put(label, lines.join(" | "));
}

fn chat_mark(s: &mut Script<'_>) -> usize {
    s.session("Alpha").mark()
}

/// Every line that shows a team member's name, for every shape of the team's format: the
/// join, quit, advancement and death lines (from Paper's events) and `/list`, `/team list`
/// and `/say` (no event).
async fn team_lines_script(server: &Server, version: GameVersion) -> Report {
    let mut s = Script::new(server, &["Alpha", "Bravo"]);
    s.version = version;
    s.join("Alpha").await;
    s.join("Bravo").await;
    s.quietly("team add red");
    s.quietly("team join red Bravo");
    let formats = [
        ("none", "\"\"", "\"\""),
        ("prefix", "\"[P] \"", "\"\""),
        ("suffix", "\"\"", "\" *\""),
        ("both", "\"[P] \"", "\" *\""),
        ("styled empty prefix", "{text:\"\",color:\"red\"}", "\" *\""),
    ];
    for (format, prefix, suffix) in formats {
        for color in ["reset", "blue"] {
            let case = format!("{format}, color {color}");
            s.quietly(&format!("team modify red prefix {prefix}"));
            s.quietly(&format!("team modify red suffix {suffix}"));
            s.quietly(&format!("team modify red color {color}"));
            s.quietly("advancement revoke Bravo only minecraft:story/mine_stone");
            s.settle().await;

            let mark = chat_mark(&mut s);
            s.quit_seen("Bravo", "Alpha").await;
            chat_row(&mut s, format!("{case}: quit"), mark);
            let mark = chat_mark(&mut s);
            s.join("Bravo").await;
            chat_row(&mut s, format!("{case}: join"), mark);

            for command in [
                "advancement grant Bravo only minecraft:story/mine_stone",
                "list",
                "team list red",
                "execute as Bravo run say hi",
                "kill Bravo",
            ] {
                let mark = chat_mark(&mut s);
                s.quietly(command);
                s.settle().await;
                chat_row(&mut s, format!("{case}: {command}"), mark);
            }
            s.session("Bravo")
                .send(&ClientCommand {
                    action: ClientCommandAction::PerformRespawn,
                })
                .await
                .unwrap();
            s.settle().await;
        }
    }
    s.finish().await
}

fn team_lines(test: &str, version: GameVersion) {
    log_to_stdout();
    let setup = Setup {
        version,
        ..Setup::default()
    };
    let (paper_report, plank_report) = on_both(|kind| {
        let server = Server::start(kind, &setup);
        runtime().block_on(team_lines_script(&server, version))
    });
    let all = rows(&paper_report, &plank_report);
    for row in &all {
        println!(
            "{}\n  Paper: {}\n  Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    compare(test, &all, &[], &[]);
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn team_lines_differential() {
    team_lines("team_lines_differential", GameVersion::V26_3);
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn team_lines_differential_26_4() {
    team_lines("team_lines_differential_26_4", GameVersion::V26_4);
}

// ---------------------------------------------------------------------------------------------
// Test: where an RCON command runs when the world spawn is in another level
// ---------------------------------------------------------------------------------------------

/// The answers to RCON commands without `execute in` while the world spawn is in the nether:
/// `forceload query` names the command's level and chunk, `setworldspawn` without arguments
/// its level and position (and moves the world spawn there, which the last commands undo).
fn rcon_level_script(server: &Server) -> Report {
    let mut rcon = server.connect();
    let mut report = Report::default();
    for command in [
        "execute in minecraft:the_nether run setworldspawn 40 70 40",
        "forceload query ~ ~",
        "setworldspawn",
        "execute in minecraft:the_nether run setworldspawn 40 70 40",
        "execute in minecraft:overworld run setworldspawn 0 -60 0",
        "forceload query ~ ~",
    ] {
        report.put(format!("rcon: {command}"), rcon.command(command).unwrap());
    }
    report
}

fn rcon_level(test: &str, version: GameVersion) {
    log_to_stdout();
    let setup = Setup {
        version,
        dimensions: true,
        ..Setup::default()
    };
    let (paper_report, plank_report) =
        on_both(|kind| rcon_level_script(&Server::start(kind, &setup)));
    let all = rows(&paper_report, &plank_report);
    for row in &all {
        println!(
            "{}\n  Paper: {}\n  Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    // Both answers come from the overworld, at the nether spawn's position.
    for label in ["rcon: forceload query ~ ~", "rcon: setworldspawn"] {
        let row = all.iter().find(|row| row.label == label).unwrap();
        assert!(
            row.paper.contains("minecraft:overworld"),
            "{label}: {}",
            row.paper
        );
    }
    compare(test, &all, &[], &[]);
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn rcon_level_differential() {
    rcon_level("rcon_level_differential", GameVersion::V26_3);
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn rcon_level_differential_26_4() {
    rcon_level("rcon_level_differential_26_4", GameVersion::V26_4);
}

// ---------------------------------------------------------------------------------------------
// Test 6: scoreboard.dat round trip — a file Paper writes loads in Plank, and the file
// Plank writes loads back in Paper, field for field.
// ---------------------------------------------------------------------------------------------

/// Copies a directory tree (the testkit's own worlds included).
fn copy_tree_local(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree_local(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// The `data` compound of a world's `data/scoreboard.dat`, and its lists sorted by their
/// canonical form (the two servers do not promise an entry order).
fn board_parts(world: &Path) -> (String, String, String, BTreeMap<String, String>) {
    let candidates = [
        world.join("data/minecraft/scoreboard.dat"),
        world.join("data/scoreboard.dat"),
        world.join("world/data/minecraft/scoreboard.dat"),
        world.join("world/data/scoreboard.dat"),
    ];
    let file = candidates
        .iter()
        .find(|path| path.exists())
        .cloned()
        .unwrap_or_else(|| {
            fn walk(dir: &Path, depth: usize, out: &mut String) {
                if depth == 0 {
                    return;
                }
                if let Ok(entries) = std::fs::read_dir(dir) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        let _ = write!(out, "{} ", path.display());
                        if path.is_dir() {
                            walk(&path, depth - 1, out);
                        }
                    }
                }
            }
            let mut listing = String::new();
            walk(world, 3, &mut listing);
            panic!(
                "scoreboard.dat exists under {} (tree: {listing})",
                world.display()
            )
        });
    let root = plank_anvil::nbt_file::read_gzip_nbt(&file)
        .expect("scoreboard.dat reads")
        .unwrap_or_else(|| panic!("scoreboard.dat exists at {}", file.display()));
    let data = root.compound("data").expect("the data compound").clone();
    let sorted = |key: &str| {
        let mut rows: Vec<String> = data
            .list(key)
            .unwrap_or_default()
            .iter()
            .map(|entry| {
                // Team membership is a set on both servers; sort it before comparing.
                if key == "Teams"
                    && let Tag::Compound(team) = entry
                    && let Some(players) = team.list("Players")
                {
                    let mut team = team.clone();
                    let mut names: Vec<String> = players
                        .iter()
                        .filter_map(|p| p.as_str().map(str::to_owned))
                        .collect();
                    names.sort();
                    team.insert(
                        "Players",
                        Tag::List(names.into_iter().map(Tag::String).collect()),
                    );
                    return canon(&Tag::Compound(team));
                }
                canon(entry)
            })
            .collect();
        rows.sort();
        rows.join("\n")
    };
    let scores: BTreeMap<String, String> = data
        .list("PlayerScores")
        .unwrap_or_default()
        .iter()
        .map(|entry| {
            let Tag::Compound(compound) = entry else {
                panic!("score entry is a compound");
            };
            let key = format!(
                "{}:{}",
                compound.string("Objective").unwrap_or_default(),
                compound.string("Name").unwrap_or_default()
            );
            (key, canon(entry))
        })
        .collect();
    (
        sorted("Objectives"),
        sorted("Teams"),
        canon(&Tag::Compound(
            data.compound("DisplaySlots").cloned().unwrap_or_default(),
        )),
        scores,
    )
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn scoreboard_dat_round_trip() {
    log_to_stdout();
    let base = tempfile::tempdir().unwrap();
    let setup = [
        "scoreboard objectives add points dummy {\"text\":\"Points\"}",
        "scoreboard objectives modify points rendertype hearts",
        "scoreboard objectives modify points displayautoupdate true",
        "scoreboard objectives setdisplay sidebar points",
        "scoreboard players set Alpha points 7",
        "scoreboard players set #counter points 3",
        "scoreboard players display name Alpha points {\"text\":\"Al\"}",
        "scoreboard players display numberformat Alpha points fixed {\"text\":\"pts\"}",
        "scoreboard objectives add menu trigger",
        "scoreboard players enable Alpha menu",
        "team add red",
        "team modify red color red",
        "team modify red prefix {\"text\":\"[R] \"}",
        "team modify red suffix {\"text\":\"!\"}",
        "team modify red friendlyFire false",
        "team modify red collisionRule never",
        "team modify red seeFriendlyInvisibles false",
        "team modify red nametagVisibility hideForOtherTeams",
        "team join red Alpha",
        "team join red #counter",
    ];
    // Paper writes the board.
    let paper_home = base.path().join("paperhome");
    let paper = ThrowawayPaper::start_with(
        &paper_home,
        &PaperProps::flat(VIEW_DISTANCE),
        &ThrowawayExtras::default(),
    )
    .unwrap();
    let mut paper_rcon = paper
        .rcon_target()
        .wait_ready(Duration::from_secs(60))
        .unwrap();
    // A joined player makes Paper materialize and save the world.
    runtime().block_on(async {
        let mut session = Session::join(paper.addr(), "Alpha").await.unwrap();
        session.wait_ready().await.unwrap();
        session.disconnect().await.unwrap();
    });
    for command in setup {
        let answer = paper_rcon.command(command).unwrap();
        assert!(
            !answer.contains("Unknown") && !answer.contains("Incorrect"),
            "{command}: {answer}"
        );
    }
    let save_answer = paper_rcon.command("save-all flush").unwrap();
    assert!(
        save_answer.contains("Saved"),
        "save-all flush: {save_answer}"
    );
    let paper_world = base.path().join("paperworld");
    paper.copy_out("/data/world", &paper_world).unwrap();
    assert!(
        paper_world.join("level.dat").exists(),
        "the copied world has its level.dat"
    );
    drop(paper);
    let (objectives, teams, slots, scores) = board_parts(&paper_world);
    assert!(objectives.contains("points"), "Paper saved the objective");
    assert!(
        teams.contains("TeamColor"),
        "Paper saved the team color: {teams}"
    );
    assert_eq!(
        scores.get("points:Alpha").map(|s| s.contains("Score: 7")),
        Some(true)
    );

    // Plank reads it, changes one score and saves.
    let world = TempWorld::copy_from(&paper_world).unwrap();
    let mut settings = reference_settings();
    settings.view_distance = VIEW_DISTANCE;
    settings.simulation_distance = VIEW_DISTANCE;
    let config = reference_world(world.path());
    let mut launch =
        launch_config_with(&world, settings, config, None, PlankConfig::default()).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    let server = start_plank_launch(world, launch).unwrap();
    let mut rcon = RconTarget::new(server.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD)
        .wait_ready(Duration::from_secs(60))
        .unwrap();
    let answer = rcon.command("scoreboard players get Alpha points").unwrap();
    assert!(answer.contains('7'), "Plank read Alpha's score: {answer}");
    let answer = rcon
        .command("scoreboard players get #counter points")
        .unwrap();
    assert!(
        answer.contains('3'),
        "Plank read #counter's score: {answer}"
    );
    let answer = rcon.command("team list red").unwrap();
    assert!(
        answer.contains("Alpha") && answer.contains("#counter"),
        "Plank read the team: {answer}"
    );
    rcon.command("scoreboard players set Alpha points 8")
        .unwrap();
    rcon.command("save-all").unwrap();
    // Keep the TempWorld alive until the Paper session below has copied it.
    let plank_world_holder = server.shutdown();
    let plank_world = plank_world_holder.path().to_path_buf();
    let (objectives2, teams2, slots2, scores2) = board_parts(&plank_world);
    assert_eq!(objectives2, objectives, "objectives field for field");
    assert_eq!(teams2, teams, "teams field for field");
    assert_eq!(slots2, slots, "display slots field for field");
    assert_eq!(
        scores2.get("points:Alpha").map(|s| s.contains("Score: 8")),
        Some(true),
        "Plank wrote the new score"
    );
    assert_eq!(
        scores2.get("points:#counter"),
        scores.get("points:#counter"),
        "the untouched score is field for field the same"
    );
    assert_eq!(
        scores2.get("menu:Alpha"),
        scores.get("menu:Alpha"),
        "the unlocked trigger score kept its Locked flag"
    );

    // Paper reads Plank's file back and saves it again unchanged.
    let paper_home2 = base.path().join("paperworld3");
    copy_tree_local(&plank_world, &paper_home2).unwrap();
    let paper = ThrowawayPaper::start_with(
        &paper_home2,
        &PaperProps::flat(VIEW_DISTANCE),
        &ThrowawayExtras::default(),
    )
    .unwrap();
    let mut paper_rcon = paper
        .rcon_target()
        .wait_ready(Duration::from_secs(60))
        .unwrap();
    let answer = paper_rcon
        .command("scoreboard players get Alpha points")
        .unwrap();
    assert!(answer.contains('8'), "Paper read Plank's score: {answer}");
    let answer = paper_rcon.command("team list red").unwrap();
    assert!(
        answer.contains("Alpha") && answer.contains("#counter"),
        "Paper read Plank's team: {answer}"
    );
    paper_rcon.command("save-all flush").unwrap();
    let paper_world2 = base.path().join("paperworld2");
    paper.copy_out("/data/world", &paper_world2).unwrap();
    drop(paper);
    let (objectives3, teams3, slots3, scores3) = board_parts(&paper_world2);
    assert_eq!(
        objectives3, objectives2,
        "objectives after the second round trip"
    );
    assert_eq!(teams3, teams2, "teams after the second round trip");
    assert_eq!(slots3, slots2, "display slots after the second round trip");
    assert_eq!(scores3, scores2, "scores after the second round trip");
}

// ---------------------------------------------------------------------------------------------
// Test: a tagged pig saved with its chunk is still found by its tag after a reload
// ---------------------------------------------------------------------------------------------

/// Reads until the pig's chunk neither counts as loaded nor shows the pig to a selector:
/// only then does the pig that comes back later come from disk.
async fn wait_until_unloaded(s: &mut Script<'_>) {
    let deadline = tokio::time::Instant::now() + UNLOAD_WAIT;
    loop {
        let loaded = s.quietly("execute if loaded 200 -60 200");
        let found = s.quietly("execute if entity @e[tag=saved_pig]");
        if loaded.contains("Test failed") && found.contains("Test failed") {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "unloading the pig's chunk: still there after {UNLOAD_WAIT:?}: {loaded:?}, {found:?}"
        );
        s.session("Alpha")
            .pump_for(Duration::from_millis(500))
            .await
            .unwrap();
    }
}

/// Summons a tagged pig away from spawn, saves it, unloads and reloads its chunk (the player
/// teleports away and back), then selects it by tag and kills it. Console commands, so the
/// rows carry no operator packet order; the reload settles before the first query.
async fn pig_reload_script(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha"]);
    s.join("Alpha").await;
    // Far from spawn, so no spawn ticket keeps the chunk loaded.
    s.quietly("tp Alpha 200 -60 200");
    s.settle().await;
    s.quietly("summon minecraft:pig 200 -60 200 {Tags:[\"saved_pig\"],NoAI:1b}");
    s.settle().await;
    s.quietly("save-all flush");
    // The player leaves: the chunk unloads (both servers keep it for a while first).
    s.quietly("tp Alpha 0 -60 0");
    s.settle().await;
    wait_until_unloaded(&mut s).await;
    // Back: the chunk loads from disk (the entity phase adopts it after the load).
    s.quietly("tp Alpha 200 -60 200");
    s.settle().await;
    // The settle returns on a lull, which can come before the chunk packet: give the
    // reload and its entity phase a generous margin.
    tokio::time::sleep(Duration::from_secs(10)).await;
    s.settle().await;
    s.rcon("say plain-console-say").await;
    s.rcon("data get entity @e[tag=saved_pig,limit=1] Tags")
        .await;
    s.rcon("execute if entity @e[tag=saved_pig] run say pig-from-disk")
        .await;
    s.rcon("kill @e[tag=saved_pig]").await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    s.settle().await;
    s.rcon("data get entity @e[tag=saved_pig,limit=1] Tags")
        .await;
    s.rcon("execute if entity @e[tag=saved_pig] run say pig-still-there")
        .await;
    s.report
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn commands_pig_reload_differential() {
    log_to_stdout();
    let setup = Setup::default();
    let (paper_report, plank_report) = on_both(|kind| {
        let server = Server::start(kind, &setup);
        runtime().block_on(pig_reload_script(&server))
    });
    let all = rows(&paper_report, &plank_report);
    for row in &all {
        println!(
            "{}\n  Paper: {}\n  Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    compare("commands_pig_reload_differential", &all, &[], &[]);
}

// ---------------------------------------------------------------------------------------------
// Test 7: the per-tick criteria of both players, for objectives added before and after the
// second one joined
// ---------------------------------------------------------------------------------------------

const CRITERIA: [(&str, &str); 4] = [
    ("hp", "health"),
    ("fd", "food"),
    ("xp", "xp"),
    ("lv", "level"),
];

/// Reads every criterion objective (`early` and `late` ones) of both players.
async fn read_criteria(s: &mut Script<'_>) {
    for holder in ["Alpha", "Bravo"] {
        for (objective, _) in CRITERIA {
            for when in ["early", "late"] {
                s.rcon(&format!(
                    "scoreboard players get {holder} {objective}_{when}"
                ))
                .await;
            }
        }
    }
}

async fn criteria_script(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha", "Bravo"]);
    s.join("Alpha").await;
    s.quietly("fill -2 -60 -2 2 -59 2 minecraft:air");
    s.quietly("fill -2 -61 -2 2 -61 2 minecraft:stone");
    // Healing and its food cost depend on the ticks run; without it every value is fixed.
    s.quietly("gamerule natural_health_regeneration false");
    for (objective, criterion) in CRITERIA {
        s.quietly(&format!(
            "scoreboard objectives add {objective}_early {criterion}"
        ));
    }
    s.settle().await;
    s.join("Bravo").await;
    for (objective, criterion) in CRITERIA {
        s.quietly(&format!(
            "scoreboard objectives add {objective}_late {criterion}"
        ));
    }
    s.settle().await;
    read_criteria(&mut s).await;
    // A change of every value, different for the two players. The hunger effect lasts 40
    // ticks and drains a fixed amount; the sleep lets it run out.
    for command in [
        "damage Alpha 4 minecraft:generic",
        "damage Bravo 6 minecraft:generic",
        "xp add Alpha 3 levels",
        "xp add Alpha 5 points",
        "xp add Bravo 7 levels",
        "xp add Bravo 9 points",
        "effect give @a minecraft:hunger 2 255",
    ] {
        s.quietly(command);
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    s.settle().await;
    read_criteria(&mut s).await;
    s.finish().await
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn scoreboard_criteria_differential() {
    log_to_stdout();
    let setup = Setup::default();
    let (paper_report, plank_report) = on_both(|kind| {
        let server = Server::start(kind, &setup);
        runtime().block_on(criteria_script(&server))
    });
    let all = rows(&paper_report, &plank_report);
    for row in &all {
        println!(
            "{}\n  Paper: {}\n  Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    compare("scoreboard_criteria_differential", &all, &[], &[]);
}

// ---------------------------------------------------------------------------------------------
// The filters and renderers themselves (no Docker)
// ---------------------------------------------------------------------------------------------

fn row(paper: &str, plank: &str) -> [Row; 1] {
    [Row::new("r", paper, plank)]
}

fn with_rule(filter: Filter, paper: &str, plank: &str) -> Vec<String> {
    let rules = [Rule {
        label: "r",
        filter,
        why: "",
    }];
    problems(&row(paper, plank), &[], &rules)
}

#[test]
fn only_the_order_of_the_said_lines_is_free() {
    let say = |name: &str| format!("disguised_chat content: Text(\"hi\") name {name}");
    let (a, b) = (say("a"), say("b"));
    let rule = Filter::SayOrder {
        text: "hi",
        count: 2,
    };
    let row = |lines: &[&str]| lines.join(" | ");
    let paper = row(&["x", &b, &a, "y"]);
    assert!(with_rule(rule, &paper, &row(&["x", &a, &b, "y"])).is_empty());
    // The other lines keep their order, the said lines their content and their number.
    for plank in [
        row(&["y", &a, &b, "x"]),
        row(&["x", &a, &say("c"), "y"]),
        row(&["x", &a, "y"]),
        row(&["x", &a, &b, &b, "y"]),
    ] {
        assert!(!with_rule(rule, &paper, &plank).is_empty(), "{plank}");
    }
    assert!(
        !with_rule(rule, &a, &a).is_empty(),
        "one line on both sides"
    );
}

#[test]
fn a_pin_whose_sides_agree_is_reported() {
    let known = [Known {
        label: "r",
        paper: Expect::Has("x"),
        plank: Expect::Has("x"),
        why: "",
    }];
    assert_eq!(
        problems(&row("x a", "x b"), &known, &[]),
        Vec::<String>::new()
    );
    let stale = problems(&row("x", "x"), &known, &[]);
    assert!(stale[0].starts_with("pin no longer needed r"), "{stale:?}");
}

#[test]
fn the_open_rules_keep_everything_else_of_a_row() {
    let extra = Filter::PaperOnly {
        lines: &[&["x", "y"]],
        unordered: false,
    };
    assert!(with_rule(extra, "a | x y | b", "a | b").is_empty());
    // Gone, sent by Plank too, or another line differing.
    assert!(!with_rule(extra, "a | b", "a | b").is_empty());
    assert!(!with_rule(extra, "a | x y | b", "a | x y | b").is_empty());
    assert!(!with_rule(extra, "a | x y | b", "b | a").is_empty());
    let text = Filter::Fragment {
        paper: "90",
        plank: "40",
    };
    assert!(with_rule(text, "rot 90 | a", "rot 40 | a").is_empty());
    assert!(!with_rule(text, "rot 90 | a", "rot 40 | b").is_empty());
    assert!(!with_rule(text, "rot 90 | a", "rot 90 | a").is_empty());
    assert!(!with_rule(text, "rot 90", "rot 41").is_empty());
}

/// A lookup answer as a row shows it, with invented values: the profile in a command string
/// and in the player object. An empty `signature` leaves the field out.
fn invented_answer(timestamp: u64, url: &str, signature: &str) -> String {
    let value = base64::engine::general_purpose::STANDARD.encode(format!(
        "{{\n  \"timestamp\" : {timestamp},\n  \"profileId\" : \"0a1b\",\n  \
         \"profileName\" : \"Invented\",\n  \
         \"textures\" : {{ \"SKIN\" : {{ \"url\" : \"{url}\" }} }}\n}}"
    ));
    let (in_string, in_compound) = if signature.is_empty() {
        (String::new(), String::new())
    } else {
        (
            format!("signature:\\\"{signature}\\\","),
            format!("signature: \"{signature}\", "),
        )
    };
    format!(
        "system {{translate: \"commands.fetchprofile.name.success\", with: [\"Invented\", \
         \"give {{properties:[{{name:\\\"textures\\\",{in_string}value:\\\"{value}\\\"}}]}}\", \
         {{player: {{properties: [{{name: \"textures\", {in_compound}value: \"{value}\"}}]}}}}]}}"
    )
}

#[test]
fn a_looked_up_profile_differs_only_in_time_and_signature_bytes() {
    let lookup = |id| Filter::Lookup {
        kind: "name",
        id,
        plank_refused: false,
    };
    let check = |paper: &str, plank: &str| with_rule(lookup("0a1b"), paper, plank).len();
    let paper = invented_answer(1_000_000, "http://invented/a", "AAAA+/aa==");
    let later = invented_answer(2_000_017, "http://invented/a", "BBBB/+bb==");
    assert_eq!(check(&paper, &later), 0);
    let unsigned = invented_answer(2_000_017, "http://invented/a", "");
    assert_eq!(check(&paper, &unsigned), 1);
    assert_eq!(check(&unsigned, &paper), 1);
    let other = invented_answer(2_000_017, "http://invented/b", "BBBB/+bb==");
    assert_eq!(check(&paper, &other), 1);
    let failed = "system {translate: \"commands.fetchprofile.name.failure\"}";
    assert_eq!(check(failed, &later), 0);
    // Without Paper's answer Plank's has to be signed and of the profile asked for.
    assert_eq!(check(failed, &unsigned), 1);
    assert_eq!(with_rule(lookup("0a1c"), failed, &later).len(), 1);
    assert_eq!(check(&paper, failed), 1);
    assert_eq!(check(failed, failed), 0);
    // Another line of the row is still compared when Paper was refused.
    assert_eq!(check(&format!("{failed} | commands"), &later), 1);
    // A refused Plank is accepted only with its log saying so, and Paper's answer signed.
    let refused = Filter::Lookup {
        kind: "name",
        id: "0a1b",
        plank_refused: true,
    };
    assert!(with_rule(refused, &paper, failed).is_empty());
    assert_eq!(with_rule(refused, &unsigned, failed).len(), 1);
}

#[test]
fn only_a_refusal_or_no_connection_counts_as_a_refused_lookup() {
    let line = |request: &str, reason: &str| {
        vec![format!(
            "WARN x: profile lookup failed ({request}): {reason}\n"
        )]
    };
    for reason in ["HTTP status 429", "HTTP status 503", "no connection"] {
        assert!(plank_was_refused("name", &line("name", reason)));
        assert!(plank_was_refused("name", &line("profile", reason)));
        assert!(plank_was_refused("id", &line("profile", reason)));
        assert!(!plank_was_refused("id", &line("name", reason)));
    }
    for reason in [
        "HTTP status 403",
        "HTTP status 5000",
        "answer too large",
        "request failed",
    ] {
        assert!(!plank_was_refused("name", &line("name", reason)));
    }
    assert!(!plank_was_refused("name", &[]));
}

#[test]
fn the_rules_keep_everything_else_of_a_row() {
    assert!(with_rule(Filter::Unordered, "a | b", "b | a").is_empty());
    assert_eq!(with_rule(Filter::Unordered, "a | a | b", "b | a").len(), 1);
    let op = Filter::PlankOrder("e | c");
    assert_eq!(with_rule(op, "c | e", "e | c | s").len(), 1);
    assert!(with_rule(op, "s | c | e", "e | c | s").is_empty());
    assert!(with_rule(op, "e | c", "c | e")[0].contains("not in the order"));
    assert!(with_rule(Filter::NoWaypoints, "a | waypoint Track x", "a").is_empty());
    assert_eq!(
        with_rule(Filter::NoWaypoints, "a | waypoint Track x", "b").len(),
        1
    );
    let line = Filter::Line {
        paper: &["death", "red"],
        plank: &["death"],
    };
    assert!(with_rule(line, "a | death red", "a | death").is_empty());
    // Another line differs, the known line is missing, or it is no longer different.
    assert_eq!(with_rule(line, "a | death red", "b | death").len(), 1);
    assert!(!with_rule(line, "a | death red", "a").is_empty());
    assert!(with_rule(line, "death red", "death red")[0].contains("pin no longer needed"));
    let args = Filter::ArgsOf("drop.single");
    assert!(
        with_rule(
            args,
            "system {translate: \"drop.single\", with: [\"cod\"]} | a",
            "system {translate: \"drop.single\", with: [\"salmon\"]} | a"
        )
        .is_empty()
    );
    assert_eq!(
        with_rule(
            args,
            "system {translate: \"drop.single\", with: [\"cod\"]} | a",
            "system {translate: \"drop.single\", with: [\"cod\"]}"
        )
        .len(),
        1
    );
}

#[test]
fn late_lines_leave_their_row_but_are_still_counted() {
    let mut report = Report::default();
    report.put("x @Alpha", "system \"kept\" | swing_animation other");
    report.put("y @Alpha #2", "system {translate: \"death.attack.mob\"}");
    report.put("z @Alpha", "swing_animation other");
    gather_late_lines(&mut report, &["x @Alpha", "y @Alpha #2"], &["Alpha"]);
    let value = |label: &str| {
        report
            .rows
            .iter()
            .find(|(l, _)| l == label)
            .unwrap()
            .1
            .as_str()
    };
    assert_eq!(value("x @Alpha"), "system \"kept\"");
    assert_eq!(value("y @Alpha #2"), "-");
    assert_eq!(value("z @Alpha"), "swing_animation other");
    assert_eq!(
        value("late lines @Alpha"),
        "swing_animation other | system {translate: \"death.attack.mob\"}"
    );
}

#[test]
fn only_random_uuids_are_masked() {
    let random = uuid::Uuid::from_u128(0x0123_4567_89ab_4cde_8f01_2345_6789_abcd);
    let offline = offline_uuid("Alpha");
    assert_eq!(
        mask_random_uuids(&format!("a {random} b {offline}")),
        format!("a <uuid> b {offline}")
    );
    let ints = |id: uuid::Uuid| canon(&Tag::IntArray(plank_types::text::uuid_to_ints(id).to_vec()));
    assert_eq!(
        mask_random_uuids(&format!("{{uuid: {}}}", ints(random))),
        "{uuid: <uuid>}"
    );
    let fixed = "IntArray([11, 22, 33, 44])";
    assert_eq!(mask_random_uuids(fixed), fixed);
    assert_eq!(mask_random_uuids(&ints(offline)), ints(offline));
}

fn captured<P: plank_protocol::Encode>(id: i32, packet: &P) -> Captured {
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
fn sound_and_border_packets_are_shown() {
    let shown = |packet: Captured| line(&packet, None, &[]);
    let explode = plank_types::Identifier::minecraft("entity.generic.explode").unwrap();
    let mut sound = Sound {
        sound: SoundEventRef::Direct {
            location: explode.clone(),
            fixed_range: None,
        },
        source: VarInt(0),
        x: 8,
        y: -480,
        z: 0,
        volume: 0.5,
        pitch: 1.5,
        seed: 123,
    };
    assert_eq!(
        shown(captured(cb::SOUND, &sound)).unwrap(),
        "sound minecraft:entity.generic.explode range None source 0 at 1 -60 0 volume 0.5 \
         pitch 1.5 seed #"
    );
    sound.sound = SoundEventRef::Registry(1);
    assert_eq!(shown(captured(cb::SOUND, &sound)), None);
    assert_eq!(
        shown(captured(
            cb::STOP_SOUND,
            &StopSound {
                source: Some(VarInt(4)),
                sound: Some(explode),
            }
        ))
        .unwrap(),
        "stop_sound source Some(4) sound minecraft:entity.generic.explode"
    );
    assert_eq!(
        shown(captured(
            cb::SET_BORDER_LERP_SIZE,
            &SetBorderLerpSize {
                old_size: 100.0,
                new_size: 120.0,
                lerp_time: plank_protocol::types::VarLong(100),
            }
        ))
        .unwrap(),
        "set_border_lerp_size 100 -> 120 over 100"
    );
    let mut border = InitializeBorder {
        center_x: 10.0,
        center_z: -5.0,
        old_size: 107.3,
        new_size: 120.0,
        lerp_time: plank_protocol::types::VarLong(63),
        absolute_max_size: VarInt(29_999_984),
        warning_blocks: VarInt(12),
        warning_time: VarInt(10),
    };
    assert_eq!(
        shown(captured(cb::INITIALIZE_BORDER, &border)).unwrap(),
        "initialize_border center 10 -5 size ~ -> 120 over ~ max 29999984 warning 12 blocks 10"
    );
    border.lerp_time = plank_protocol::types::VarLong(0);
    border.old_size = 120.0;
    assert!(
        shown(captured(cb::INITIALIZE_BORDER, &border))
            .unwrap()
            .contains("size 120 -> 120 over 0")
    );
}
