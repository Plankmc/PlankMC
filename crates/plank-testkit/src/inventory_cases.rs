//! Shared machinery of the M7 item, inventory, container and recipe suites (M7+M8 design §3
//! W5 row R, §4): `tests/differential_inventory.rs`, `tests/differential_recipes.rs` (Docker)
//! and `tests/inventory_e2e.rs` (in-process Plank only).
//!
//! * [`Server`] starts a throwaway Paper or an in-process Plank with the same settings (flat,
//!   offline, RCON, spawn protection off, no mobs) and stops it, handing its world back for
//!   the saved-state cross-loads.
//! * [`Script`] drives named players ([`Session`]s) and RCON on one server and records what
//!   each player received after every step as `(label, value)` rows of a [`Report`].
//! * [`events`] renders the packets a step produced as normalised lines: entity ids become
//!   player names and `E1`, `E2`, ... per row; sound seeds, item velocities and motion are left
//!   out, and so are the pitches the server draws at random ([`random_pitch`]); spawns of
//!   players and other entities alike show their rotation ([`spawn_rotation`]); Paper's
//!   hash-ordered collections (attribute lists, the initial
//!   `recipe_book_add`, consecutive unlock packets) are sorted; the chest lid `block_event`
//!   Paper repeats every 5 ticks (spike S4) is shown only when it changes; `stateId`s and
//!   stacks (decoded with `plank-items`, patch as a map) are compared exactly.
//! * [`compare`] matches the rows of both servers by label; [`Known`] pins a deliberate
//!   difference (both sides and the reason), M6 style, and fails a pin whose rows are all equal.
//! * [`side_by_side`] runs a suite's Paper and Plank halves at the same time; a [`Script`]
//!   reads all its players at the same time, each until its own quiet period.
//!
//! The client actions are those of [`crate::interaction`]; [`blind`] builds a click that
//! predicts nothing, so the server's answer shows every slot it changed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use plank_config::PlankConfig;
use plank_items::ItemStack;
use plank_net::RconSettings;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    AddEntity, Animate, BlockChangedAck, BlockEvent, BlockUpdate, ClickType, ContainerClose,
    ContainerSetData, EntityDataValue, EntityEvent, InteractionHand, MountScreenOpen, OpenScreen,
    PlaceGhostRecipe, RecipeBookAdd, RecipeBookRemove, RecipeBookSettings, RemoveEntities,
    SetEntityData, SetHeldSlot, Sound, SoundEventRef, SwingAnimation, TakeItemEntity,
    UpdateAttributes, UseItemOn,
};
use plank_protocol::types::{BlockHitResult, EncodedStack, VarInt};
use plank_protocol::{Decode, State, decode_exact};
use plank_types::BlockPos;

use crate::client::{
    Captured, JoinTrace, Kicked, KnownPacks, LoginOptions, Session, SystemMessage, plain_text,
};
use crate::comparison_rules::{random_pitch, spawn_rotation};
use crate::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_settings, reference_world,
    start_plank_launch,
};
use crate::interaction::Click;
use crate::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayExtras, ThrowawayPaper};
use crate::rcon::{Rcon, RconTarget};
use crate::stacks;
use crate::tick_cases::{add_tick_objective, death_time, parse_score, player_ticks_command};

/// View and simulation distance of both servers.
pub const VIEW_DISTANCE: u8 = 2;
/// Quiet period after an action before its packets count as complete (packets that are not
/// rendered, such as item motion or the repeated lid events, do not break the quiet).
pub const QUIET: Duration = Duration::from_millis(700);
/// Upper bound of one settle.
pub const MAX: Duration = Duration::from_secs(8);
/// Long enough for a thrown item (40 ticks of pickup delay) to be picked up again.
pub const PICKUP_WAIT: Duration = Duration::from_millis(2800);
/// The sequences of the uses a script sends to learn that the server handled what it had sent
/// ([`Script::handled`]) start here; a client counts its own from zero. Their
/// acknowledgements are not rendered.
const OWN_SEQUENCES: i32 = 1 << 30;
/// A stone floor around the spawn, laid once a player has loaded the chunks: blocks placed on
/// grass turn it into dirt and dirt next to grass turns into grass on random ticks, which
/// would add block updates at random steps ([`Server::prepare`] also turns random ticks off).
pub const STONE_FLOOR: &str = "fill -8 -61 -8 8 -61 8 minecraft:smooth_stone";

// =============================================================================================
// Servers
// =============================================================================================

/// Which server a report came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The throwaway Paper.
    Paper,
    /// The in-process Plank.
    Plank,
}

/// A server under test.
#[allow(
    clippy::large_enum_variant,
    reason = "one harness value per test; boxing buys nothing"
)]
pub enum Server {
    /// A throwaway Paper container.
    Paper(ThrowawayPaper),
    /// An in-process Plank with RCON on 127.0.0.1.
    Plank(PlankUnderTest),
}

impl Server {
    /// A throwaway Paper (flat, offline, spawn protection off) on a copy of `world` (a missing
    /// or empty folder starts a new world).
    pub fn paper(world: &Path) -> Result<Self> {
        let props = PaperProps::flat(VIEW_DISTANCE).with("spawn-protection", "0");
        let paper = ThrowawayPaper::start_with(world, &props, &ThrowawayExtras::default())?;
        println!("Paper build: {}", paper.build());
        Ok(Self::Paper(paper))
    }

    /// A throwaway Paper of `version` (26.4 needs its reference container's runtime).
    pub fn paper_version(world: &Path, version: plank_data::GameVersion) -> Result<Self> {
        let props = match version {
            plank_data::GameVersion::V26_3 => {
                PaperProps::flat(VIEW_DISTANCE).with("spawn-protection", "0")
            }
            plank_data::GameVersion::V26_4 => crate::harness::paper_26_4_props(VIEW_DISTANCE),
        };
        let paper = ThrowawayPaper::start_with(world, &props, &ThrowawayExtras::default())?;
        println!("Paper build: {}", paper.build());
        Ok(Self::Paper(paper))
    }

    /// Plank of `version` on `world` with the same settings and RCON enabled.
    pub fn plank_version(world: TempWorld, version: plank_data::GameVersion) -> Result<Self> {
        let mut settings = reference_settings();
        settings.view_distance = VIEW_DISTANCE;
        settings.simulation_distance = VIEW_DISTANCE;
        settings.spawn_protection = 0;
        let config = reference_world(world.path());
        let mut plank = PlankConfig::default();
        plank.world.game_version = version;
        let mut launch = launch_config_with(&world, settings, config, None, plank)?;
        launch.rcon = Some(RconSettings {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            password: THROWAWAY_RCON_PASSWORD.to_owned(),
        });
        Ok(Self::Plank(start_plank_launch(world, launch)?))
    }

    /// Plank on `world` with the same settings and RCON enabled.
    pub fn plank(world: TempWorld) -> Result<Self> {
        let mut settings = reference_settings();
        settings.view_distance = VIEW_DISTANCE;
        settings.simulation_distance = VIEW_DISTANCE;
        settings.spawn_protection = 0;
        let config = reference_world(world.path());
        let mut launch =
            launch_config_with(&world, settings, config, None, PlankConfig::default())?;
        launch.rcon = Some(RconSettings {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            password: THROWAWAY_RCON_PASSWORD.to_owned(),
        });
        Ok(Self::Plank(start_plank_launch(world, launch)?))
    }

    /// Plank on a new world.
    pub fn plank_new() -> Result<Self> {
        Self::plank(TempWorld::empty()?)
    }

    /// Which server this is.
    pub fn kind(&self) -> Kind {
        match self {
            Self::Paper(_) => Kind::Paper,
            Self::Plank(_) => Kind::Plank,
        }
    }

    /// The game address.
    pub fn addr(&self) -> SocketAddr {
        match self {
            Self::Paper(paper) => paper.addr(),
            Self::Plank(plank) => plank.local_addr(),
        }
    }

    /// The remote console of the server.
    pub fn rcon_target(&self) -> Result<RconTarget> {
        Ok(match self {
            Self::Paper(paper) => paper.rcon_target(),
            Self::Plank(plank) => RconTarget::new(
                plank.rcon_addr().context("Plank runs without RCON")?,
                THROWAWAY_RCON_PASSWORD,
            ),
        })
    }

    /// A connected remote console.
    pub fn connect(&self) -> Result<Rcon> {
        self.rcon_target()?.wait_ready(Duration::from_secs(60))
    }

    /// The same world rules on both servers: no mobs, no random respawn offset, clear
    /// weather, no random ticks and no mob griefing; Paper's flat world also starts with
    /// animals, which are removed.
    ///
    /// Without random ticks (`random_tick_speed 0`, as the tick suites and the settled
    /// reference worlds use) nothing changes a block at random on either server: grass under a
    /// placed block turning into dirt, dirt next to grass turning into grass (both servers run
    /// them since M9b), at whatever step the tick happens to fall. Without mob griefing (as on
    /// the long-lived Paper reference) an animal Paper generates with a chunk loaded later
    /// cannot graze grass into dirt (`remove_far_animals` in the window 0 suite removes those
    /// animals too).
    pub fn prepare(&self) -> Result<()> {
        let mut rcon = self.connect()?;
        for rule in [
            "gamerule spawn_mobs false",
            "gamerule spawn_monsters false",
            "gamerule mob_drops false",
            "gamerule respawn_radius 0",
            "gamerule random_tick_speed 0",
            "gamerule mob_griefing false",
            "weather clear 1000000",
        ] {
            rcon.command(rule)?;
        }
        if self.kind() == Kind::Paper {
            rcon.command("kill @e[type=!minecraft:player]")?;
            std::thread::sleep(Duration::from_secs(2));
            rcon.command("kill @e[type=!minecraft:player]")?;
        }
        Ok(())
    }

    /// Stops the server cleanly and returns its world: Plank's own folder, or a copy of
    /// Paper's `/data/world` (the container is removed).
    pub fn stop(self) -> Result<TempWorld> {
        match self {
            Self::Plank(plank) => Ok(plank.shutdown()),
            Self::Paper(paper) => {
                let world = TempWorld::empty()?;
                std::fs::remove_dir(world.path())?;
                paper.stop_and_copy_world(world.path())?;
                Ok(world)
            }
        }
    }
}

// =============================================================================================
// Reports and comparison
// =============================================================================================

/// What one script observed on one server, in order.
#[derive(Debug, Default, Clone)]
pub struct Report {
    /// `(label, value)` rows.
    pub rows: Vec<(String, String)>,
}

impl Report {
    /// Adds a row; a label used before gets a ` #n` suffix (both servers run the same script,
    /// so the suffixes line up).
    pub fn put(&mut self, label: impl Into<String>, value: impl Into<String>) {
        let base = label.into();
        let mut label = base.clone();
        let mut n = 1;
        while self.rows.iter().any(|(l, _)| *l == label) {
            n += 1;
            label = format!("{base} #{n}");
        }
        self.rows.push((label, value.into()));
    }

    /// The value of the row `label`.
    pub fn get(&self, label: &str) -> Option<&str> {
        self.rows
            .iter()
            .find(|(l, _)| l == label)
            .map(|(_, v)| v.as_str())
    }
}

/// One compared value.
#[derive(Debug, Clone)]
pub struct Row {
    /// The step and player.
    pub label: String,
    /// Paper's value.
    pub paper: String,
    /// Plank's value.
    pub plank: String,
}

impl Row {
    /// A row.
    pub fn new(
        label: impl Into<String>,
        paper: impl Into<String>,
        plank: impl Into<String>,
    ) -> Self {
        Self {
            label: label.into(),
            paper: paper.into(),
            plank: plank.into(),
        }
    }
}

/// The rows of two reports, matched by label (in the order of the Paper report, then labels
/// only Plank has).
pub fn rows(paper: &Report, plank: &Report) -> Vec<Row> {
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
pub enum Expect {
    /// Exactly this value.
    Is(&'static str),
    /// A value containing this text.
    Has(&'static str),
    /// A value not containing this text.
    Lacks(&'static str),
    /// Exactly one of these values (a side whose order depends on the server's tick timing).
    OneOf(&'static [&'static str]),
    /// A whole number from `.0` to `.1`, both included (a count that varies in real time while
    /// its upper bound is exact).
    Between(u64, u64),
}

impl Expect {
    /// Whether `value` is what this side is pinned to.
    pub fn matches(self, value: &str) -> bool {
        match self {
            Self::Is(expected) => value == expected,
            Self::Has(part) => value.contains(part),
            Self::Lacks(part) => !value.contains(part),
            Self::OneOf(values) => values.contains(&value),
            Self::Between(low, high) => value
                .parse::<u64>()
                .is_ok_and(|number| (low..=high).contains(&number)),
        }
    }
}

/// The start of [`Known::why`] for a pin that may find its rows equal: it is needed in one of
/// the two game versions only, or only in some runs. The rest of the reason says which and why.
pub const SOMETIMES_EQUAL: &str = "sometimes equal: ";

/// A recorded difference between Paper and Plank: the row label, what each side shows and
/// why. A label ending in `*` pins every row whose label starts with the rest.
///
/// A pin whose rows are all equal on both sides is stale and fails, unless it says that its
/// difference varies: a side pinned as [`Expect::OneOf`] or [`Expect::Between`], or a reason
/// that starts with [`SOMETIMES_EQUAL`].
#[derive(Debug, Clone, Copy)]
pub struct Known {
    /// The row label (or a prefix followed by `*`).
    pub label: &'static str,
    /// Paper's side.
    pub paper: Expect,
    /// Plank's side.
    pub plank: Expect,
    /// Why they differ (documentation; mirrored in `docs/known-differences.md`).
    pub why: &'static str,
}

impl Known {
    fn may_be_equal(&self) -> bool {
        let varies = |side| matches!(side, Expect::OneOf(_) | Expect::Between(..));
        varies(self.paper) || varies(self.plank) || self.why.starts_with(SOMETIMES_EQUAL)
    }

    fn covers(&self, label: &str) -> bool {
        match self.label.strip_suffix('*') {
            Some(prefix) => label.starts_with(prefix),
            None => self.label == label,
        }
    }
}

/// Compares the rows: equal values pass; a row covered by `known` must show the pinned value
/// on each side, every pin must cover at least one row and (see [`Known`]) at least one of its
/// rows must differ. No rows at all and a script's `…: error` row are problems too: two
/// servers stopped by the same error compare equal and nothing after it is compared.
/// Returns every problem found.
pub fn compare(rows: &[Row], known: &[Known]) -> Vec<String> {
    let mut failures = compare_subset(rows, known);
    if rows.is_empty() {
        failures.push("NO ROWS: nothing was compared".to_owned());
    }
    failures
}

/// [`compare`] for a part of a scene's rows, which may hold none: the caller fails when the
/// scene has no row at all.
pub fn compare_subset(rows: &[Row], known: &[Known]) -> Vec<String> {
    let mut failures = Vec::new();
    let mut used = BTreeSet::new();
    let mut differing = BTreeSet::new();
    for row in rows {
        if row.label.ends_with(": error") {
            failures.push(format!(
                "SCRIPT STOPPED {}\n  Paper: {}\n  Plank: {}",
                row.label, row.paper, row.plank
            ));
        }
        match known.iter().find(|k| k.covers(&row.label)) {
            Some(k) => {
                used.insert(k.label);
                if row.paper != row.plank {
                    differing.insert(k.label);
                }
                if !(k.paper.matches(&row.paper) && k.plank.matches(&row.plank)) {
                    failures.push(format!(
                        "KNOWN DIFFERENCE CHANGED {}\n  Paper: {}\n  Plank: {}",
                        row.label, row.paper, row.plank
                    ));
                }
            }
            None if row.paper == row.plank => {}
            None => failures.push(format!(
                "DIFFERENT {}\n  Paper: {}\n  Plank: {}",
                row.label, row.paper, row.plank
            )),
        }
    }
    for k in known {
        if !used.contains(k.label) {
            failures.push(format!("KNOWN DIFFERENCE WITHOUT A ROW {}", k.label));
        } else if !differing.contains(k.label) && !k.may_be_equal() {
            failures.push(format!(
                "pin no longer needed: both sides are equal in {}",
                k.label
            ));
        }
    }
    failures
}

/// Prints every row (values clipped) and panics with every problem [`compare`] found.
pub fn assert_rows(test: &str, rows: &[Row], known: &[Known]) {
    for row in rows {
        let mark = if row.paper == row.plank { " " } else { "!" };
        println!(
            "{mark} {}\n \
                Paper: {}\n \
                Plank: {}",
            row.label,
            clip(&row.paper, 800),
            clip(&row.plank, 800)
        );
    }
    let failures = compare(rows, known);
    println!(
        "{test}: {} rows compared ({} of them `-` on both sides), {} problems",
        rows.len(),
        rows.iter()
            .filter(|row| row.paper == "-" && row.plank == "-")
            .count(),
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{test}: {} problems\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// `text` cut to at most `max` bytes (at a character boundary), with `...` when cut.
pub fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

/// Lower-case hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

// =============================================================================================
// Rendering
// =============================================================================================

/// A stack as `count item {type=value, !type}` (`-` when empty): the patch as a map (entries
/// sorted by component type, since the order on the wire is not significant), without the
/// `minecraft:` prefixes and with unset text styles left out.
pub fn stack_text(stack: &ItemStack) -> String {
    if stack.is_empty() {
        return "-".to_owned();
    }
    let mut out = format!("{} {}", stack.count(), stack.item().name());
    let patch = stack.patch();
    if !patch.is_empty() {
        let mut entries: Vec<(u8, String)> = patch
            .added()
            .map(|(ty, value)| (ty.raw(), format!("{}={value:?}", ty.name())))
            .chain(
                patch
                    .removed()
                    .map(|ty| (ty.raw(), format!("!{}", ty.name()))),
            )
            .collect();
        entries.sort();
        let entries: Vec<String> = entries.into_iter().map(|(_, e)| e).collect();
        let _ = write!(out, " {{{}}}", entries.join(", "));
    }
    compact(&out)
}

/// Debug text made shorter: no `minecraft:` prefixes, no all-default text styles or empty
/// `extra` lists.
fn compact(text: &str) -> String {
    const UNSET_STYLE: &str = concat!(
        ", style: Style { color: None, shadow_color: None, bold: None, italic: None, ",
        "underlined: None, strikethrough: None, obfuscated: None, click_event: None, ",
        "hover_event: None, insertion: None, font: None }"
    );
    text.replace("minecraft:", "")
        .replace(UNSET_STYLE, "")
        .replace(", extra: []", "")
}

/// A pre-encoded stack as [`stack_text`], or its bytes when `plank-items` cannot read it.
pub fn encoded_text(stack: &EncodedStack) -> String {
    match stacks::decode_stack(stack) {
        Ok(s) => stack_text(&s),
        Err(_) => format!("<raw {}>", hex(stack.as_bytes())),
    }
}

/// The `n` optional stacks and the carried stack at the start of `input`, as text. When one
/// stack cannot be measured (a component `plank-items` cannot read, such as a locked stack),
/// its length is found by trying every split that lets the rest decode; that stack is shown
/// as its bytes.
fn stacks_text(input: &[u8], n: usize) -> Option<(Vec<String>, String)> {
    let mut rest = input;
    let mut items = Vec::with_capacity(n);
    for index in 0..=n {
        let mut cursor = rest;
        let text = if let Ok(stack) = stacks::read_stack(&mut cursor) {
            encoded_text(&stack)
        } else {
            // Try each length for this stack; the rest must decode exactly.
            let (len, tail) = (1..=rest.len()).find_map(|len| {
                let (_, after) = rest.split_at(len);
                let mut probe = after;
                for _ in index + 1..=n {
                    stacks::read_stack(&mut probe).ok()?;
                }
                probe.is_empty().then_some((len, after))
            })?;
            cursor = tail;
            format!("<raw {}>", hex(&rest[..len]))
        };
        rest = cursor;
        if index < n {
            items.push(text);
        } else {
            return rest.is_empty().then_some((items, text));
        }
    }
    None
}

/// What [`events`] shows besides the inventory, entity and block packets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    /// The recipe book packets (`recipe_book_*`, `place_ghost_recipe`, `update_recipes`).
    pub recipes: bool,
}

/// Whether a packet can render as a line, so it keeps a settle going. Everything else
/// (keep-alives, chunks, item motion, player data, the lid `block_event` Paper repeats every 5
/// ticks while a chest is open) does not break the quiet.
fn is_signal(packet: &Captured) -> bool {
    packet.state == State::Play
        && matches!(
            packet.id,
            cb::OPEN_SCREEN
                | cb::CONTAINER_SET_CONTENT
                | cb::CONTAINER_SET_SLOT
                | cb::CONTAINER_SET_DATA
                | cb::CONTAINER_CLOSE
                | cb::SET_CURSOR_ITEM
                | cb::SET_PLAYER_INVENTORY
                | cb::SET_HELD_SLOT
                | cb::SET_EQUIPMENT
                | cb::ENTITY_EVENT
                | cb::SWING_ANIMATION
                | cb::ANIMATE
                | cb::ADD_ENTITY
                | cb::TAKE_ITEM_ENTITY
                | cb::REMOVE_ENTITIES
                | cb::SOUND
                | cb::BLOCK_UPDATE
                | cb::BLOCK_CHANGED_ACK
                | cb::SYSTEM_CHAT
                | cb::SET_ACTION_BAR_TEXT
                | cb::DISCONNECT
                | cb::MOUNT_SCREEN_OPEN
                | cb::RECIPE_BOOK_ADD
                | cb::RECIPE_BOOK_REMOVE
                | cb::RECIPE_BOOK_SETTINGS
                | cb::PLACE_GHOST_RECIPE
        )
}

/// What the renderer remembers while it scans a trace.
#[derive(Default)]
struct RenderState {
    /// Entities added so far and their type.
    things: BTreeMap<i32, i32>,
    /// The last lid event per position.
    lids: BTreeMap<(i32, i32, i32), (u8, u8)>,
    /// Labels of unnamed entities in the current row (`E1`, `E2`, ...).
    labels: BTreeMap<i32, String>,
}

impl RenderState {
    fn who(&mut self, id: i32, names: &BTreeMap<i32, String>) -> String {
        if let Some(name) = names.get(&id) {
            return name.clone();
        }
        let next = self.labels.len() + 1;
        self.labels
            .entry(id)
            .or_insert_with(|| format!("E{next}"))
            .clone()
    }
}

fn body_of<T: Decode>(packet: &Captured) -> Result<T> {
    Ok(decode_exact::<T>(&packet.body)?)
}

/// The packets `trace` received at or after index `from`, one normalised line each (see
/// the module docs). `names` maps the entity ids of the script's players to their names.
pub fn events(
    trace: &JoinTrace,
    from: usize,
    names: &BTreeMap<i32, String>,
    options: Options,
) -> Vec<String> {
    let mut state = RenderState::default();
    let mut out: Vec<String> = Vec::new();
    // Consecutive `recipe_book_add` (replace = false) packets, merged into one sorted line.
    let mut unlocks: Vec<String> = Vec::new();
    let mut started = false;
    for (index, packet) in trace.packets.iter().enumerate() {
        if packet.state != State::Play {
            continue;
        }
        let emit = index >= from;
        if emit && !started {
            // Entity labels count from E1 in every row.
            state.labels.clear();
            started = true;
        }
        let line = match render(packet, &mut state, names, options, emit) {
            Ok(line) => line,
            Err(e) => Some(format!("{} <{e:#}> {}", packet.name(), hex(&packet.body))),
        };
        let Some(line) = line else { continue };
        if !emit {
            continue;
        }
        if let Some(entries) = line.strip_prefix("unlock ") {
            unlocks.push(entries.to_owned());
            continue;
        }
        flush_unlocks(&mut unlocks, &mut out);
        out.push(line);
    }
    flush_unlocks(&mut unlocks, &mut out);
    out
}

fn flush_unlocks(unlocks: &mut Vec<String>, out: &mut Vec<String>) {
    if unlocks.is_empty() {
        return;
    }
    let mut all: Vec<String> = unlocks
        .drain(..)
        .flat_map(|s| s.split(' ').map(str::to_owned).collect::<Vec<_>>())
        .filter(|s| !s.is_empty())
        .collect();
    all.sort_by_key(|entry| {
        entry
            .split(':')
            .next()
            .and_then(|id| id.parse::<i64>().ok())
            .unwrap_or(i64::MAX)
    });
    out.push(format!("recipe_book_add [{}]", all.join(" ")));
}

/// One packet as a line (`None`: not shown). `emit` is false while the renderer only
/// catches up with the packets before the row.
#[allow(clippy::too_many_lines, reason = "one arm per packet kind")]
fn render(
    packet: &Captured,
    state: &mut RenderState,
    names: &BTreeMap<i32, String>,
    options: Options,
    emit: bool,
) -> Result<Option<String>> {
    let body = packet.body.as_slice();
    Ok(Some(match packet.id {
        cb::OPEN_SCREEN => {
            let open: OpenScreen = body_of(packet)?;
            compact(&format!(
                "open_screen w{} type {} {:?}",
                open.container_id.0, open.menu_type.0, open.title
            ))
        }
        cb::MOUNT_SCREEN_OPEN => {
            let open: MountScreenOpen = body_of(packet)?;
            format!(
                "mount_screen_open w{} columns {} entity {}",
                open.container_id.0,
                open.inventory_columns.0,
                state.who(open.entity_id, names)
            )
        }
        cb::CONTAINER_SET_CONTENT => {
            let mut input = body;
            let id = VarInt::decode(&mut input)?.0;
            let state_id = VarInt::decode(&mut input)?.0;
            let n = usize::try_from(VarInt::decode(&mut input)?.0)?;
            match stacks_text(input, n) {
                Some((items, carried)) => {
                    let items: Vec<String> = items
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| *s != "-")
                        .map(|(i, s)| format!("{i}={s}"))
                        .collect();
                    format!(
                        "content w{id} s{state_id} n{n} [{}] carried {carried}",
                        items.join(", ")
                    )
                }
                None => format!("content w{id} s{state_id} n{n} <raw {}>", hex(input)),
            }
        }
        cb::CONTAINER_SET_SLOT => {
            if let Ok(set) = stacks::decode_container_set_slot(body) {
                format!(
                    "slot w{} s{} #{} {}",
                    set.container_id.0,
                    set.state_id.0,
                    set.slot,
                    encoded_text(&set.stack)
                )
            } else {
                let mut input = body;
                let id = VarInt::decode(&mut input)?.0;
                let state_id = VarInt::decode(&mut input)?.0;
                let slot = i16::decode(&mut input)?;
                format!("slot w{id} s{state_id} #{slot} <raw {}>", hex(input))
            }
        }
        cb::SET_CURSOR_ITEM => match stacks::decode_set_cursor_item(body) {
            Ok(set) => format!("cursor {}", encoded_text(&set.stack)),
            Err(_) => format!("cursor <raw {}>", hex(body)),
        },
        cb::SET_PLAYER_INVENTORY => {
            if let Ok(set) = stacks::decode_set_player_inventory(body) {
                format!("inventory #{} {}", set.slot.0, encoded_text(&set.stack))
            } else {
                let mut input = body;
                let slot = VarInt::decode(&mut input)?.0;
                format!("inventory #{slot} <raw {}>", hex(input))
            }
        }
        cb::CONTAINER_SET_DATA => {
            let data: ContainerSetData = body_of(packet)?;
            format!("data w{} {}={}", data.container_id.0, data.id, data.value)
        }
        cb::CONTAINER_CLOSE => {
            let close: ContainerClose = body_of(packet)?;
            format!("close w{}", close.container_id.0)
        }
        cb::SET_HELD_SLOT => {
            let held: SetHeldSlot = body_of(packet)?;
            format!("held {}", held.slot.0)
        }
        cb::SET_EQUIPMENT => {
            let set = stacks::decode_set_equipment(body)?;
            let who = state.who(set.entity_id.0, names);
            let entries: Vec<String> = set
                .entries
                .iter()
                .map(|e| format!("{}={}", e.slot, encoded_text(&e.stack)))
                .collect();
            format!("equipment {who} [{}]", entries.join(", "))
        }
        cb::ENTITY_EVENT => {
            let event: EntityEvent = body_of(packet)?;
            // Permission levels (24..=28) belong to the command suites.
            if (24..=28).contains(&event.event) {
                return Ok(None);
            }
            format!(
                "entity_event {} {}",
                state.who(event.entity_id, names),
                event.event
            )
        }
        cb::SWING_ANIMATION => {
            let swing: SwingAnimation = body_of(packet)?;
            format!(
                "swing {} hand {} kind {} duration {}",
                state.who(swing.entity_id.0, names),
                swing.hand.0,
                swing.kind.0,
                swing.duration.0
            )
        }
        cb::ANIMATE => {
            let animate: Animate = body_of(packet)?;
            format!(
                "animate {} {}",
                state.who(animate.entity_id.0, names),
                animate.action
            )
        }
        cb::ADD_ENTITY => {
            let add: AddEntity = body_of(packet)?;
            let kind = entry_name("minecraft:entity_type", add.entity_type.0);
            state.things.insert(add.entity_id.0, add.entity_type.0);
            if !emit {
                return Ok(None);
            }
            let mut line = format!(
                "add_entity {} type {} at ({:.2}, {:.2}, {:.2})",
                state.who(add.entity_id.0, names),
                add.entity_type.0,
                add.x,
                add.y,
                add.z
            );
            line.push_str(&spawn_rotation(kind.trim_start_matches("minecraft:"), &add));
            line
        }
        cb::SET_ENTITY_DATA => {
            let data: SetEntityData = match body_of(packet) {
                Ok(data) => data,
                // Player data with values the protocol crate does not model.
                Err(_) => return Ok(None),
            };
            if !state.things.contains_key(&data.entity_id.0) {
                return Ok(None);
            }
            let values: Vec<String> = data
                .items
                .iter()
                .map(|item| match &item.value {
                    EntityDataValue::ItemStack(stack) => {
                        format!("{}={}", item.index, encoded_text(stack))
                    }
                    other => format!("{}={other:?}", item.index),
                })
                .collect();
            if !emit {
                return Ok(None);
            }
            format!(
                "entity_data {} [{}]",
                state.who(data.entity_id.0, names),
                values.join(", ")
            )
        }
        cb::TAKE_ITEM_ENTITY => {
            let take: TakeItemEntity = body_of(packet)?;
            format!(
                "take {} by {} amount {}",
                state.who(take.item_id.0, names),
                state.who(take.player_id.0, names),
                take.amount.0
            )
        }
        cb::REMOVE_ENTITIES => {
            let remove: RemoveEntities = body_of(packet)?;
            let ids: Vec<i32> = remove
                .entity_ids
                .iter()
                .map(|id| id.0)
                .filter(|id| state.things.contains_key(id))
                .collect();
            for id in &ids {
                state.things.remove(id);
            }
            if ids.is_empty() || !emit {
                return Ok(None);
            }
            let who: Vec<String> = ids.iter().map(|id| state.who(*id, names)).collect();
            format!("remove [{}]", who.join(", "))
        }
        cb::SOUND => {
            let sound: Sound = body_of(packet)?;
            let (id, name) = match sound.sound {
                SoundEventRef::Registry(id) => {
                    let name = entry_name("minecraft:sound_event", id);
                    (id.to_string(), name.to_owned())
                }
                SoundEventRef::Direct { location, .. } => {
                    (location.to_string(), location.to_string())
                }
            };
            let mut line = format!(
                "sound {id} source {} at ({}, {}, {}) volume {}",
                sound.source.0, sound.x, sound.y, sound.z, sound.volume
            );
            let from_block = sound.source.0 == 4;
            if !random_pitch(&name, from_block, sound.volume, sound.pitch) {
                let _ = write!(line, " pitch {}", sound.pitch);
            }
            line
        }
        cb::BLOCK_EVENT => {
            let event: BlockEvent = body_of(packet)?;
            let key = (event.pos.x, event.pos.y, event.pos.z);
            if state.lids.insert(key, (event.b0, event.b1)) == Some((event.b0, event.b1)) {
                return Ok(None);
            }
            format!(
                "block_event ({}, {}, {}) {} {} block {}",
                event.pos.x, event.pos.y, event.pos.z, event.b0, event.b1, event.block.0
            )
        }
        cb::BLOCK_UPDATE => {
            let update: BlockUpdate = body_of(packet)?;
            format!(
                "block ({}, {}, {}) {}",
                update.pos.x, update.pos.y, update.pos.z, update.state.0
            )
        }
        cb::BLOCK_CHANGED_ACK => {
            let ack: BlockChangedAck = body_of(packet)?;
            if ack.sequence.0 >= OWN_SEQUENCES {
                return Ok(None);
            }
            format!("ack {}", ack.sequence.0)
        }
        cb::SYSTEM_CHAT => {
            let chat = SystemMessage::from_body(body)?;
            format!(
                "{} {}",
                if chat.overlay { "overlay" } else { "chat" },
                chat.plain()
            )
        }
        cb::DISCONNECT => format!("kicked {}", Kicked::from_body(State::Play, body).reason),
        cb::SET_ACTION_BAR_TEXT => {
            let text = plank_nbt::from_network_bytes(body)
                .ok()
                .and_then(|(tag, _)| tag)
                .map_or_else(|| format!("<raw {}>", hex(body)), |t| plain_text(&t));
            format!("actionbar {text}")
        }
        cb::UPDATE_ATTRIBUTES => {
            let update: UpdateAttributes = body_of(packet)?;
            let mut attributes: Vec<String> = update
                .attributes
                .iter()
                .map(|a| {
                    let mut modifiers: Vec<String> = a
                        .modifiers
                        .iter()
                        .map(|m| format!("{} {} op {}", m.id, m.amount, m.operation.0))
                        .collect();
                    modifiers.sort();
                    format!("{}={} [{}]", a.attribute.0, a.base, modifiers.join(", "))
                })
                .collect();
            attributes.sort();
            format!(
                "attributes {} {}",
                state.who(update.entity_id.0, names),
                attributes.join(" ")
            )
        }
        cb::RECIPE_BOOK_ADD if options.recipes => {
            let add: RecipeBookAdd = body_of(packet)?;
            if add.replace {
                let mut entries: Vec<String> = add
                    .entries
                    .iter()
                    .map(|e| format!("{}:{}", e.contents.id.0, e.flags))
                    .collect();
                entries.sort_by_key(|e| {
                    e.split(':')
                        .next()
                        .and_then(|id| id.parse::<i64>().ok())
                        .unwrap_or(i64::MAX)
                });
                format!("recipe_book_add replace [{}]", entries.join(" "))
            } else {
                let entries: Vec<String> = add
                    .entries
                    .iter()
                    .map(|e| format!("{}:{}", e.contents.id.0, e.flags))
                    .collect();
                format!("unlock {}", entries.join(" "))
            }
        }
        cb::RECIPE_BOOK_REMOVE if options.recipes => {
            let remove: RecipeBookRemove = body_of(packet)?;
            let ids: Vec<String> = remove.recipes.iter().map(|id| id.0.to_string()).collect();
            format!("recipe_book_remove [{}]", ids.join(" "))
        }
        cb::RECIPE_BOOK_SETTINGS if options.recipes => {
            let settings: RecipeBookSettings = body_of(packet)?;
            format!("recipe_book_settings {settings:?}")
        }
        cb::PLACE_GHOST_RECIPE if options.recipes => {
            let ghost: PlaceGhostRecipe = body_of(packet)?;
            format!("ghost w{} {:?}", ghost.container_id.0, ghost.display)
        }
        cb::UPDATE_RECIPES if options.recipes => "update_recipes".to_owned(),
        _ => return Ok(None),
    }))
}

/// The name of entry `id` of `registry` in a captured packet (empty when unknown). The client
/// translates what it reads to the canonical ids, whatever version its session speaks.
fn entry_name(registry: &str, id: i32) -> &'static str {
    let version = plank_data::translation::canonical_version();
    u32::try_from(id)
        .ok()
        .and_then(|id| plank_data::registry::static_registry_for(version, registry)?.entry(id))
        .unwrap_or_default()
}

/// The number of `update_advancements` packets `trace` received at or after `from`.
pub fn advancement_packets(trace: &JoinTrace, from: usize) -> usize {
    trace.play_since(from, cb::UPDATE_ADVANCEMENTS).count()
}

// =============================================================================================
// Players and scripts
// =============================================================================================

/// A click that predicts nothing (no changed slots, an empty carried stack): the server
/// answers with every slot and the carried stack it changed.
pub fn blind(container_id: i32, slot: i16, button: i8, input: ClickType) -> Click {
    Click::pickup(container_id, slot, button).input(input)
}

/// Runs `plank` on a second thread while `paper` runs on this one, and returns both results
/// (Paper's first), so a suite takes about as long as its Paper half. The Plank half is
/// in-process, so it adds no memory; it starts once `paper` calls [`Started::now`] (after its
/// container is up, so it does not compete with Paper's start for the CPU) or returns. When
/// `paper` panics before that, `plank` does not run; a panic of either half is resumed once
/// both threads are done.
pub fn side_by_side<P, K>(
    paper: impl FnOnce(&Started) -> P,
    plank: impl FnOnce() -> K + Send,
) -> (P, K)
where
    K: Send,
{
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let plank = scope.spawn(move || rx.recv().is_ok().then(plank));
        let started = Started(tx);
        let paper = paper(&started);
        started.now();
        drop(started);
        match plank.join() {
            Ok(Some(plank)) => (paper, plank),
            Ok(None) => unreachable!("the Plank half runs once the Paper half returned"),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

/// Lets the Plank half of [`side_by_side`] begin.
pub struct Started(std::sync::mpsc::Sender<()>);

impl Started {
    /// The Paper server is up: the Plank half may start (later calls do nothing).
    pub fn now(&self) {
        let _ = self.0.send(());
    }
}

/// Polls every future of `futures` on the current task until all are done, and returns their
/// outputs in order (the players of a script are read at the same time).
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

/// Reads `session` until no rendered packet arrived for `quiet`. A kick is an error carrying a
/// [`Kicked`].
///
/// # Errors
/// Fails too when the packets have not stopped after `max`.
pub async fn settle(session: &mut Session, quiet: Duration, max: Duration) -> Result<()> {
    let deadline = tokio::time::Instant::now() + max;
    loop {
        let now = tokio::time::Instant::now();
        let mark = session.mark();
        let window = quiet.min(deadline - now);
        let busy = session
            .pump_until(window, &mut |t| {
                t.packets
                    .get(mark..)
                    .is_some_and(|new| new.iter().any(is_signal))
            })
            .await?;
        // A window cut short by `max` proves no quiet.
        if !busy && window == quiet {
            return Ok(());
        }
        if window < quiet {
            bail!("rendered packets did not stop for {quiet:?} within {max:?}");
        }
    }
}

/// One player of a script.
pub struct Player {
    /// The name.
    pub name: &'static str,
    /// The connection (kept after a kick for its trace).
    pub session: Option<Session>,
    /// Still connected.
    pub online: bool,
}

/// Where each player's trace stood when a step began (`None`: offline).
pub type Marks = Vec<Option<usize>>;

/// Named players and the remote console of one server, and the rows they produced.
pub struct Script<'a> {
    server: &'a Server,
    rcon: Rcon,
    /// The players.
    pub players: Vec<Player>,
    /// The rows so far.
    pub report: Report,
    options: Options,
    /// Entity id → player name, for every player that joined (ids differ per server).
    names: BTreeMap<i32, String>,
    /// How long a player must receive nothing rendered for a step to be complete.
    quiet: Duration,
    /// The uses [`Script::handled`] sent so far.
    barriers: i32,
    /// The game version the sessions speak.
    version: plank_data::GameVersion,
}

impl<'a> Script<'a> {
    /// A script for `players` on `server`.
    pub fn new(server: &'a Server, players: &[&'static str], options: Options) -> Result<Self> {
        // Item entity data and recipe displays carry nested stacks.
        stacks::install();
        // Before anyone joins, for [`Script::wait_server_ticks`].
        let mut rcon = server.connect()?;
        add_tick_objective(&mut rcon)?;
        Ok(Self {
            server,
            rcon,
            players: players
                .iter()
                .map(|&name| Player {
                    name,
                    session: None,
                    online: false,
                })
                .collect(),
            report: Report::default(),
            options,
            names: BTreeMap::new(),
            quiet: QUIET,
            barriers: 0,
            version: plank_data::GameVersion::default(),
        })
    }

    /// The same script speaking `version` (the login handshake).
    #[must_use]
    pub fn with_version(mut self, version: plank_data::GameVersion) -> Self {
        self.version = version;
        self
    }

    /// The same script settling after `quiet` instead of [`QUIET`] (a suite whose longest
    /// wait between two rendered packets of a step was measured shorter).
    #[must_use]
    pub fn with_quiet(mut self, quiet: Duration) -> Self {
        self.quiet = quiet;
        self
    }

    /// Which server the script runs on.
    pub fn kind(&self) -> Kind {
        self.server.kind()
    }

    fn index(&self, name: &str) -> Result<usize> {
        self.players
            .iter()
            .position(|p| p.name == name)
            .with_context(|| format!("no player {name} in the script"))
    }

    /// The connection of `name`.
    pub fn session(&mut self, name: &str) -> Result<&mut Session> {
        let index = self.index(name)?;
        self.players[index]
            .session
            .as_mut()
            .with_context(|| format!("{name} never joined"))
    }

    /// The entity id → name map of the players.
    pub fn names(&self) -> &BTreeMap<i32, String> {
        &self.names
    }

    /// What `name` received at or after trace index `from`, rendered like the rows.
    pub fn events_of(&self, name: &str, from: usize, options: Options) -> Result<Vec<String>> {
        let session = self.players[self.index(name)?]
            .session
            .as_ref()
            .with_context(|| format!("{name} never joined"))?;
        Ok(events(session.trace(), from, &self.names, options))
    }

    /// Records what `name` received since it joined: row `<label> @<name>` without its own
    /// join message, and row `join message position: <label> @<name>` with the order of the
    /// window-0 sends and that message (Paper sends window 0 once before the message and once
    /// after it).
    pub fn put_join(&mut self, name: &str, label: &str, options: Options) -> Result<()> {
        let joined = format!("chat multiplayer.player.joined[{name}]");
        let lines = self.events_of(name, 0, options)?;
        let position: Vec<&str> = lines
            .iter()
            .filter_map(|l| {
                if l.starts_with("content w0 ") {
                    Some("content")
                } else if l.starts_with("slot w0 ") {
                    Some("slot")
                } else if *l == joined {
                    Some("join message")
                } else {
                    None
                }
            })
            .collect();
        let rest: Vec<&str> = lines
            .iter()
            .filter(|l| **l != joined)
            .map(String::as_str)
            .collect();
        self.put(format!("{label} @{name}"), rest.join(" | "));
        self.put(
            format!("join message position: {label} @{name}"),
            position.join(", "),
        );
        Ok(())
    }

    /// `name` joins and waits until it can act; records nothing.
    pub async fn join(&mut self, name: &str) -> Result<()> {
        let index = self.index(name)?;
        let addr = self.server.addr();
        let login = LoginOptions::for_version(addr, self.version);
        let mut session = Session::join_with_login(addr, name, KnownPacks::Echo, &login).await?;
        session.wait_ready().await?;
        if let Some(id) = session.trace().own_entity_id() {
            self.names.insert(id, name.to_owned());
        }
        self.players[index].session = Some(session);
        self.players[index].online = true;
        self.settle().await
    }

    /// `name` quits cleanly (the server saves it).
    pub async fn quit(&mut self, name: &str) -> Result<()> {
        let index = self.index(name)?;
        let player = &mut self.players[index];
        if let (Some(session), true) = (player.session.take(), player.online) {
            session.disconnect().await?;
        }
        player.online = false;
        self.settle().await
    }

    /// Reads every online session until quiet (all at the same time, each until its own
    /// quiet); a kick marks the player offline.
    pub async fn settle(&mut self) -> Result<()> {
        self.read_online(None).await
    }

    /// Lets `duration` pass (reading every online player meanwhile), then settles every
    /// player.
    pub async fn wait(&mut self, duration: Duration) -> Result<()> {
        self.read_online(Some(duration)).await?;
        self.settle().await
    }

    /// Reads every online session at the same time: for `duration`, or until quiet (`None`).
    /// A kick marks the player offline; another error fails.
    async fn read_online(&mut self, duration: Option<Duration>) -> Result<()> {
        let quiet = self.quiet;
        let reads = self
            .players
            .iter_mut()
            .enumerate()
            .filter(|(_, player)| player.online)
            .filter_map(|(index, player)| {
                let session = player.session.as_mut()?;
                Some(async move {
                    let read = match duration {
                        Some(duration) => session.pump_for(duration).await,
                        None => settle(session, quiet, MAX).await,
                    };
                    (index, read)
                })
            });
        let reads = join_all(reads).await;
        for (index, read) in reads {
            if let Err(e) = read {
                let player = &mut self.players[index];
                if e.downcast_ref::<Kicked>().is_none() {
                    bail!("reading {} failed: {e:#}", player.name);
                }
                player.online = false;
            }
        }
        Ok(())
    }

    /// Waits until the server has handled everything `name` has sent, a use or dig of its own
    /// excepted: the server acknowledges only the highest sequence of a tick, so this one would
    /// take the place of theirs. A dead or sleeping player gets no answer. What is sent is a
    /// use of a block far out of its reach, which the server acknowledges in the next tick and
    /// which does nothing else, handled in the order of the connection's packets. Every player
    /// may send it. Without it a step can end before the server has read its packet, whose
    /// consequences then fall into the next step; and a click sent meanwhile carries an old
    /// state of the menu, which the server answers with the whole menu.
    ///
    /// # Errors
    /// Fails when no acknowledgement arrives within [`MAX`].
    pub async fn handled(&mut self, name: &str) -> Result<()> {
        self.barriers += 1;
        let sequence = OWN_SEQUENCES + self.barriers;
        let session = self.session(name)?;
        let mark = session.mark();
        let (pos, face, cursor) = (BlockPos::new(0, 2000, 0), 1, [0.5; 3]);
        session
            .send(&UseItemOn {
                hand: InteractionHand::MainHand,
                hit: BlockHitResult {
                    pos,
                    face,
                    cursor,
                    inside: false,
                    world_border_hit: false,
                },
                sequence: VarInt(sequence),
            })
            .await?;
        self.acknowledged(name, mark, sequence).await
    }

    /// The sequence number of the last use or dig `name` sent (0 before the first).
    pub fn sequence(&mut self, name: &str) -> Result<i32> {
        Ok(self.session(name)?.last_sequence())
    }

    /// [`Script::handled`] after an action of `name`, whatever it was: when it sent uses or
    /// digs since [`Script::sequence`] gave `before`, the acknowledgement of the last one is
    /// that proof (and stays in the row), and no use of this script's takes its place. A
    /// player that was kicked, before or by this action, has nothing left to handle.
    ///
    /// # Errors
    /// Fails when no acknowledgement arrives within [`MAX`].
    pub async fn handled_since(&mut self, name: &str, before: i32) -> Result<()> {
        if !self.players[self.index(name)?].online {
            return Ok(());
        }
        let last = self.sequence(name)?;
        let handled = if last == before {
            self.handled(name).await
        } else {
            self.acknowledged(name, 0, last).await
        };
        match handled {
            Err(e) if e.downcast_ref::<Kicked>().is_some() => {
                let index = self.index(name)?;
                self.players[index].online = false;
                Ok(())
            }
            other => other,
        }
    }

    async fn acknowledged(&mut self, name: &str, mark: usize, sequence: i32) -> Result<()> {
        let session = self.session(name)?;
        let acked = session
            .pump_until(MAX, &mut |t| {
                t.play_since(mark, cb::BLOCK_CHANGED_ACK).any(|p| {
                    decode_exact::<BlockChangedAck>(&p.body)
                        .is_ok_and(|ack| ack.sequence.0 == sequence)
                })
            })
            .await?;
        if !acked {
            bail!("{name} got no acknowledgement of {sequence} within {MAX:?}");
        }
        Ok(())
    }

    /// Reads every online player until the server has counted `n` more ticks of one of them
    /// (the counter [`crate::tick_cases::TickScript`] uses: a player's own ticks).
    ///
    /// # Errors
    /// Fails without an online player, and when no counter moves for [`MAX`].
    pub async fn wait_server_ticks(&mut self, n: i64) -> Result<()> {
        let names: Vec<&str> = self
            .players
            .iter()
            .filter(|p| p.online)
            .map(|p| p.name)
            .collect();
        if names.is_empty() {
            bail!("no player to count {n} ticks with");
        }
        let mut start = Vec::with_capacity(names.len());
        for name in &names {
            start.push(self.counted_ticks(name)?);
        }
        let (mut most, mut moved) = (0, tokio::time::Instant::now());
        loop {
            self.read_online(Some(Duration::from_millis(10))).await?;
            let mut counted = 0;
            for (name, start) in names.iter().zip(&start) {
                counted = counted.max(self.counted_ticks(name)? - start);
            }
            if counted >= n {
                return Ok(());
            }
            if counted > most {
                (most, moved) = (counted, tokio::time::Instant::now());
            } else if moved.elapsed() >= MAX {
                bail!("{names:?} counted {most} of {n} ticks and no more for {MAX:?}");
            }
        }
    }

    /// `name`'s counted ticks (0 before its first one).
    fn counted_ticks(&mut self, name: &str) -> Result<i64> {
        let answer = self.rcon.command(&player_ticks_command(name))?;
        Ok(parse_score(&answer).unwrap_or(0))
    }

    /// Where every online player's trace stands.
    pub fn begin(&self) -> Marks {
        self.players
            .iter()
            .map(|p| {
                p.online
                    .then(|| p.session.as_ref().map(Session::mark))
                    .flatten()
            })
            .collect()
    }

    /// Settles, then records what each player online at `marks` received since, as rows
    /// `<label> @<name>`.
    pub async fn end(&mut self, label: &str, marks: &Marks) -> Result<()> {
        self.settle()
            .await
            .with_context(|| format!("step `{label}`"))?;
        self.record(label, marks);
        Ok(())
    }

    /// Like [`Script::end`], but records the step only once `done` holds for the rendered
    /// rows at `marks`: reads every online player in short rounds until it does, then settles
    /// as usual so packets flushed with the awaited one are still recorded. For a step whose
    /// one awaited packet can arrive well after a quiet window [QUIET] under load (a player
    /// receives nothing else in the step, so its quiet starts running at once). The bound is
    /// [`MAX`].
    ///
    /// # Errors
    /// Fails when `done` does not hold within [`MAX`].
    pub async fn end_when<F>(&mut self, label: &str, marks: &Marks, mut done: F) -> Result<()>
    where
        F: FnMut(&Self, &Marks) -> bool,
    {
        let deadline = tokio::time::Instant::now() + MAX;
        while !done(self, marks) && tokio::time::Instant::now() < deadline {
            self.read_online(Some(Duration::from_millis(100))).await?;
        }
        if !done(self, marks) {
            bail!("step `{label}`: the awaited packet did not arrive within {MAX:?}");
        }
        self.settle().await?;
        self.record(label, marks);
        Ok(())
    }

    /// Like [`Script::end`], with each player's lines sorted: for steps whose packets come
    /// from timers that fire at a different point of the tick on each server (a container's
    /// 5-tick viewer recheck).
    pub async fn end_unordered(&mut self, label: &str, marks: &Marks) -> Result<()> {
        self.settle()
            .await
            .with_context(|| format!("step `{label}`"))?;
        self.record_lines(label, marks, true);
        Ok(())
    }

    /// Records what each player online at `marks` received since (no settling).
    pub fn record(&mut self, label: &str, marks: &Marks) {
        self.record_lines(label, marks, false);
    }

    fn record_lines(&mut self, label: &str, marks: &Marks, sorted: bool) {
        for (player, mark) in self.players.iter().zip(marks) {
            let (Some(mark), Some(session)) = (mark, player.session.as_ref()) else {
                continue;
            };
            let mut lines = events(session.trace(), *mark, &self.names, self.options);
            if sorted {
                lines.sort();
            }
            let value = if lines.is_empty() {
                "-".to_owned()
            } else {
                lines.join(" | ")
            };
            self.report.put(format!("{label} @{}", player.name), value);
        }
    }

    /// Runs `command` through RCON and records the answer and what everyone received.
    pub async fn rcon(&mut self, command: &str) -> Result<String> {
        let marks = self.begin();
        let answer = self.command(command)?;
        self.report
            .put(format!("rcon: {command} answer"), answer.clone());
        self.after_command().await?;
        self.end(&format!("rcon: {command}"), &marks).await?;
        Ok(answer)
    }

    /// Runs `command` through RCON and settles, recording nothing (setup).
    pub async fn quietly(&mut self, command: &str) -> Result<String> {
        let answer = self.command(command)?;
        self.after_command().await?;
        self.settle().await?;
        Ok(answer)
    }

    /// Runs `command` through RCON and returns the answer, waiting for nothing.
    pub fn command(&mut self, command: &str) -> Result<String> {
        self.rcon.command(command)
    }

    /// Runs `command` through RCON until `done` holds for its answer, reading every online
    /// player between the tries.
    ///
    /// # Errors
    /// Fails when `done` does not hold within 30 s.
    pub async fn command_until(&mut self, command: &str, done: fn(&str) -> bool) -> Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let answer = self.command(command)?;
            if done(&answer) {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                bail!("`{command}` still answered {answer:?} after 30 s");
            }
            self.read_online(Some(Duration::from_millis(20))).await?;
        }
    }

    /// Waits until one server tick has run after a command, so what the command changed is on
    /// its way. Nothing is waited for without an online player, or when every player's body
    /// has left its level (such a player has no tick of its own).
    async fn after_command(&mut self) -> Result<()> {
        let names: Vec<&str> = self
            .players
            .iter()
            .filter(|p| p.online)
            .map(|p| p.name)
            .collect();
        let mut removed = 0;
        for name in &names {
            let answer = self.command(&format!("data get entity {name} DeathTime"))?;
            removed += usize::from(death_time(&answer).is_some_and(|ticks| ticks >= 20));
        }
        if removed == names.len() {
            return Ok(());
        }
        self.wait_server_ticks(1).await
    }

    /// Adds a row.
    pub fn put(&mut self, label: impl Into<String>, value: impl Into<String>) {
        self.report.put(label, value);
    }

    /// The menus `name` sees.
    pub fn view(&mut self, name: &str) -> Result<stacks::MenuView> {
        self.session(name)?.menu_view()
    }

    /// The menu `name` has open (an error when none).
    pub fn open_menu(&mut self, name: &str) -> Result<i32> {
        self.view(name)?
            .open
            .ok_or_else(|| anyhow!("{name} has no menu open"))
    }

    /// Every player quits; returns the report.
    pub async fn finish(mut self) -> Result<Report> {
        let names: Vec<&'static str> = self.players.iter().map(|p| p.name).collect();
        for name in names {
            self.quit(name).await?;
        }
        Ok(self.report)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use plank_protocol::Encode;

    use super::*;

    fn captured(id: i32, body: Vec<u8>) -> Captured {
        Captured {
            state: State::Play,
            id,
            body,
            version: plank_data::GameVersion::V26_3,
        }
    }

    fn enc<T: Encode>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.encode(&mut out).unwrap();
        out
    }

    #[test]
    fn only_the_scripts_own_acknowledgements_are_left_out() {
        let line = |sequence: i32| {
            let sequence = VarInt(sequence);
            let packet = captured(cb::BLOCK_CHANGED_ACK, enc(&BlockChangedAck { sequence }));
            let mut state = RenderState::default();
            let names = BTreeMap::new();
            render(&packet, &mut state, &names, Options::default(), true).unwrap()
        };
        assert_eq!(line(3).as_deref(), Some("ack 3"));
        assert_eq!(line(OWN_SEQUENCES + 1), None);
    }

    #[test]
    fn a_stopped_script_or_no_rows_do_not_pass() {
        let stopped = [Row::new("containers: error", "no menu", "no menu")];
        assert_eq!(compare(&stopped, &[]).len(), 1);
        assert_eq!(compare(&[], &[]).len(), 1);
        assert!(compare_subset(&[], &[]).is_empty());
    }

    #[test]
    fn known_rows_match_by_label_or_prefix() {
        let rows = vec![
            Row::new("a @Alpha", "x", "x"),
            Row::new("b @Alpha", "paper side", "plank side"),
            Row::new("c @Bravo", "1", "2"),
        ];
        let known = [
            Known {
                label: "b @Alpha",
                paper: Expect::Has("paper"),
                plank: Expect::Is("plank side"),
                why: "test",
            },
            Known {
                label: "c *",
                paper: Expect::Is("1"),
                plank: Expect::Lacks("1"),
                why: "test",
            },
        ];
        assert!(compare(&rows, &known).is_empty());
        let failures = compare(&rows[..1], &known);
        assert_eq!(failures.len(), 2, "{failures:?}");
        let failures = compare(&[Row::new("d", "1", "2")], &[]);
        assert!(failures[0].starts_with("DIFFERENT d"));
    }

    fn pin(paper: Expect, plank: Expect, why: &'static str) -> Known {
        Known {
            label: "row*",
            paper,
            plank,
            why,
        }
    }

    #[test]
    fn a_pin_whose_rows_are_all_equal_is_reported() {
        let equal = [Row::new("row 1", "7", "7")];
        let stale = pin(Expect::Has("7"), Expect::Has("7"), "was different once");
        let failures = compare(&equal, &[stale]);
        assert_eq!(
            failures,
            ["pin no longer needed: both sides are equal in row*"]
        );
        // One differing row among those a prefix pin covers keeps it.
        let mixed = [Row::new("row 1", "7", "7"), Row::new("row 2", "7a", "7b")];
        assert!(compare(&mixed, &[pin(Expect::Has("7"), Expect::Has("7"), "w")]).is_empty());
        // A pin that says its difference varies may find the rows equal.
        for known in [
            pin(Expect::Between(1, 9), Expect::Is("7"), "w"),
            pin(Expect::Is("7"), Expect::OneOf(&["7", "8"]), "w"),
            pin(Expect::Is("7"), Expect::Is("7"), "sometimes equal: a timer"),
        ] {
            assert!(compare(&equal, &[known]).is_empty(), "{known:?}");
        }
    }

    #[test]
    fn mount_screens_are_shown() {
        let open = captured(
            cb::MOUNT_SCREEN_OPEN,
            enc(&MountScreenOpen {
                container_id: VarInt(2),
                inventory_columns: VarInt(5),
                entity_id: 40,
            }),
        );
        assert!(is_signal(&open));
        let trace = JoinTrace {
            packets: vec![open],
            ..JoinTrace::default()
        };
        assert_eq!(
            events(&trace, 0, &BTreeMap::new(), Options::default()),
            ["mount_screen_open w2 columns 5 entity E1"]
        );
    }

    fn type_id(registry: &str, name: &str) -> i32 {
        let found = plank_data::registry::static_registry_for(
            plank_data::translation::canonical_version(),
            registry,
        )
        .unwrap();
        (0..4096)
            .find(|&id| found.entry(id) == Some(name))
            .and_then(|id| i32::try_from(id).ok())
            .unwrap()
    }

    #[test]
    fn fixed_pitches_are_shown_and_random_ones_are_not() {
        let sound = |name: &str| {
            captured(
                cb::SOUND,
                enc(&Sound {
                    sound: SoundEventRef::Registry(type_id("minecraft:sound_event", name)),
                    source: VarInt(4),
                    x: 8,
                    y: 16,
                    z: 24,
                    volume: 0.5,
                    pitch: 0.75,
                    seed: 1,
                }),
            )
        };
        let trace = JoinTrace {
            packets: vec![
                sound("minecraft:ui.loom.take_result"),
                sound("minecraft:block.chest.open"),
                sound("minecraft:block.chest.locked"),
            ],
            ..JoinTrace::default()
        };
        let lines = events(&trace, 0, &BTreeMap::new(), Options::default());
        let ends: Vec<bool> = lines.iter().map(|l| l.ends_with(" pitch 0.75")).collect();
        assert_eq!(ends, [true, false, true], "{lines:?}");
    }

    #[test]
    fn spawn_rotation_is_shown_unless_random() {
        let add = |id: i32, name: &str| {
            captured(
                cb::ADD_ENTITY,
                enc(&AddEntity {
                    entity_id: VarInt(id),
                    uuid: plank_types::offline_uuid("x"),
                    entity_type: VarInt(type_id("minecraft:entity_type", name)),
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    velocity: plank_protocol::types::LpVec3(plank_types::Vec3::ZERO),
                    pitch: 1,
                    yaw: 2,
                    head_yaw: 3,
                    data: VarInt(0),
                }),
            )
        };
        let trace = JoinTrace {
            packets: vec![add(1, "minecraft:item"), add(2, "minecraft:armor_stand")],
            ..JoinTrace::default()
        };
        let lines = events(&trace, 0, &BTreeMap::new(), Options::default());
        // The item's yaw is drawn; its pitch and head yaw are not.
        assert!(
            lines[0].ends_with(" rot ~ 1.40625 head 4.21875"),
            "{lines:?}"
        );
        assert!(
            lines[1].ends_with(" rot 2.8125 1.40625 head 4.21875"),
            "{lines:?}"
        );
    }

    #[test]
    fn a_player_spawn_is_shown_with_its_name_position_and_rotation() {
        let player = captured(
            cb::ADD_ENTITY,
            enc(&AddEntity {
                entity_id: VarInt(7),
                uuid: plank_types::offline_uuid("x"),
                entity_type: VarInt(type_id("minecraft:entity_type", "minecraft:player")),
                x: 1.5,
                y: -60.0,
                z: 0.5,
                velocity: plank_protocol::types::LpVec3(plank_types::Vec3::ZERO),
                pitch: 32,
                yaw: 64,
                head_yaw: 64,
                data: VarInt(0),
            }),
        );
        let trace = JoinTrace {
            packets: vec![player],
            ..JoinTrace::default()
        };
        let names = BTreeMap::from([(7, "Alpha".to_owned())]);
        let lines = events(&trace, 0, &names, Options::default());
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("add_entity Alpha type "), "{lines:?}");
        assert!(
            lines[0].ends_with(" at (1.50, -60.00, 0.50) rot 90 45 head 90"),
            "{lines:?}"
        );
    }

    #[test]
    fn between_accepts_only_whole_numbers_in_range() {
        let range = Expect::Between(55, 70);
        for ok in ["55", "65", "70"] {
            assert!(range.matches(ok), "{ok}");
        }
        for bad in ["54", "71", "", "6x", "-62", "62.5"] {
            assert!(!range.matches(bad), "{bad}");
        }
    }

    #[test]
    fn repeated_lid_events_and_unlocks_are_normalised() {
        let lid = |b1: u8| {
            captured(
                cb::BLOCK_EVENT,
                enc(&BlockEvent {
                    pos: plank_types::BlockPos::new(1, -60, 2),
                    b0: 1,
                    b1,
                    block: VarInt(3),
                }),
            )
        };
        let trace = JoinTrace {
            packets: vec![lid(1), lid(1), lid(1), lid(0)],
            ..JoinTrace::default()
        };
        let names = BTreeMap::new();
        assert_eq!(
            events(&trace, 0, &names, Options::default()),
            [
                "block_event (1, -60, 2) 1 1 block 3",
                "block_event (1, -60, 2) 1 0 block 3"
            ]
        );
        // From the middle: the earlier events still count as seen.
        assert_eq!(
            events(&trace, 2, &names, Options::default()),
            ["block_event (1, -60, 2) 1 0 block 3"]
        );
        let mut unlocks = vec!["30:3".to_owned(), "4:3 12:3".to_owned()];
        let mut out = Vec::new();
        flush_unlocks(&mut unlocks, &mut out);
        assert_eq!(out, ["recipe_book_add [4:3 12:3 30:3]"]);
    }

    #[test]
    fn an_unreadable_stack_is_shown_as_its_bytes() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stone = stacks::encode_stack(&stacks::stack("stone", 2).unwrap()).unwrap();
        // One stone whose patch adds an unknown component type (200): nothing can measure it.
        let mut odd = enc(&VarInt(1));
        odd.extend(enc(&VarInt(stacks::item_id("stone").unwrap())));
        odd.extend([1, 0, 0xC8, 0x01, 7, 7]);
        let mut input = odd.clone();
        input.extend_from_slice(stone.as_bytes());
        input.push(0); // an empty slot
        input.push(0); // nothing carried
        let (items, carried) = stacks_text(&input, 3).unwrap();
        assert_eq!(
            items,
            [
                format!("<raw {}>", hex(&odd)),
                "2 stone".to_owned(),
                "-".to_owned()
            ]
        );
        assert_eq!(carried, "-");
        // A body whose rest never decodes has no reading.
        assert!(stacks_text(&[1, 2, 3], 1).is_none());
    }

    #[test]
    fn entities_are_named_per_row() {
        let names = BTreeMap::from([(7, "Alpha".to_owned())]);
        let take = |item: i32| {
            captured(
                cb::TAKE_ITEM_ENTITY,
                enc(&TakeItemEntity {
                    item_id: VarInt(item),
                    player_id: VarInt(7),
                    amount: VarInt(1),
                }),
            )
        };
        let trace = JoinTrace {
            packets: vec![take(40), take(41), take(40)],
            ..JoinTrace::default()
        };
        assert_eq!(
            events(&trace, 0, &names, Options::default()),
            [
                "take E1 by Alpha amount 1",
                "take E2 by Alpha amount 1",
                "take E1 by Alpha amount 1"
            ]
        );
        assert_eq!(
            events(&trace, 1, &names, Options::default()),
            ["take E1 by Alpha amount 1", "take E2 by Alpha amount 1"],
            "labels count from E1 in each row"
        );
    }
}
