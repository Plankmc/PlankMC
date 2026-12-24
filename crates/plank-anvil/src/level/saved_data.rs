//! Saved-data files (`{DataVersion, data}` documents) and the values Plank reads from them
//! (R52, R53, R54).
//!
//! A saved-data file is in one of four states ([`SavedDoc`]): absent, accepted, refused by the
//! `DataVersion` gate, or unreadable (corrupt or unavailable). Only an absent file may be
//! created and only an accepted one rewritten; refused and unreadable files are left exactly
//! as they are for the whole session (D9), whatever vanilla would do (it replaces a file it
//! cannot parse with defaults on its next save). A file refused for its version stops the
//! start ([`SavedDoc::load`]) instead of standing in for defaults; one without a version is
//! damage, reported and ignored.

use std::fs;
use std::path::{Path, PathBuf};

use plank_data::game_rules::{GAME_RULES as RULE_TABLE, GameRuleValue};
use plank_nbt::{Compound, Tag};
use plank_ports::{
    BorderSettings, ClockSnapshot, DragonRespawnStage, EndFightState, GameRuleSetting, LevelId,
    SpawnPoint, StoredPortalTicket, WeatherSnapshot,
};
use plank_types::{BlockPos, ChunkPos, Difficulty, GameMode, Identifier};
use tracing::warn;
use uuid::Uuid;

use crate::NewWorldOptions;
use crate::error::OpenError;
use crate::gate::{self, DataKind, Gate};
use crate::layout::{DataScope, WorldPaths};
use crate::nbt_file;
use crate::upgrade;

use super::world_gen::WorldPreset;

/// The seed and dimension generators.
pub(super) const WORLD_GEN_SETTINGS: &str = "minecraft:world_gen_settings";
/// The world clocks (day time).
pub(super) const WORLD_CLOCKS: &str = "minecraft:world_clocks";
/// The game rules.
pub(super) const GAME_RULES: &str = "minecraft:game_rules";
/// The weather.
pub(super) const WEATHER: &str = "minecraft:weather";
/// Scheduled function events (preserved, only copied by the import).
pub(super) const SCHEDULED_EVENTS: &str = "minecraft:scheduled_events";
/// The wandering trader's spawn timer (preserved, only copied by the import).
pub(super) const WANDERING_TRADER: &str = "minecraft:wandering_trader";
/// A level's world border.
pub(super) const WORLD_BORDER: &str = "minecraft:world_border";
/// The end's dragon fight (the end only).
pub(super) const ENDER_DRAGON_FIGHT: &str = "minecraft:ender_dragon_fight";
/// A level's persistent chunk tickets (M12 Q3).
pub(super) const CHUNK_TICKETS: &str = "minecraft:chunk_tickets";
/// A level's raids (M11e).
pub(super) const RAIDS: &str = "minecraft:raids";
/// The server-wide scoreboard (`data/scoreboard.dat` at the world root).
pub(super) const SCOREBOARD: &str = "minecraft:scoreboard";
/// The custom boss bars (`data/custom_boss_events.dat` at the world root since 26.x; older
/// worlds kept them in `level.dat`).
pub(super) const CUSTOM_BOSS_EVENTS: &str = "minecraft:custom_boss_events";
/// The server's stopwatches (`data/minecraft/stopwatches.dat` at the world root).
pub(super) const STOPWATCHES: &str = "minecraft:stopwatches";
/// The loot random sequences (`data/minecraft/random_sequences.dat` at the world root).
pub(super) const RANDOM_SEQUENCES: &str = "minecraft:random_sequences";
/// One map (`maps/<id>`).
pub(super) const MAPS: &str = "minecraft:maps";
/// The map id counter (`MapIndex`): `maps/last_id`.
pub(super) const MAPS_INDEX: &str = "minecraft:maps/last_id";
/// Paper's world UUID.
pub(super) const METADATA: &str = "paper:metadata";
/// Paper's per-level spawn, game time, game type and difficulty.
pub(super) const LEVEL_OVERRIDES: &str = "paper:level_overrides";

/// What reading one saved-data file found.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum SavedDoc {
    /// The file does not exist.
    Absent,
    /// The whole document (`{DataVersion, data}`), gated and with a `data` compound.
    Accepted(Compound),
    /// The gate refused its `DataVersion` (`None` when absent).
    Refused(Option<i32>),
    /// It cannot be read: not NBT, damaged gzip, an I/O error other than "not found", or no
    /// `data` compound. The text says why.
    Unreadable(String),
}

impl SavedDoc {
    /// Reads and gates the saved data `id` at `path` (gzip or raw NBT, R7).
    pub(super) fn read(path: &Path, id: &'static str) -> Self {
        match nbt_file::read_nbt_any(path) {
            Ok(None) => Self::Absent,
            Ok(Some(root)) => {
                match gate::gate(DataKind::SavedData(id), gate::data_version(&root)) {
                    Gate::Refuse { found } => Self::Refused(found),
                    Gate::Accept if root.compound("data").is_none() => {
                        Self::Unreadable("it has no data compound".to_owned())
                    }
                    Gate::Accept => Self::accept(root, id),
                }
            }
            Err(error) => Self::Unreadable(error.to_string()),
        }
    }

    /// An accepted document. The texts of some saved data can show an item, the one part of
    /// them later versions changed: an item in a form older than 26.3's refuses the file, and
    /// in 26.4 mode a document from before 26.4 gets the sounds 26.4 requires.
    fn accept(mut root: Compound, id: &'static str) -> Self {
        if ![SCOREBOARD, CUSTOM_BOSS_EVENTS, MAPS].contains(&id) {
            return Self::Accepted(root);
        }
        let Some(version) = gate::data_version(&root) else {
            return Self::Accepted(root);
        };
        if id == MAPS
            && root
                .compound("data")
                .is_some_and(|data| holds_old_marks(data, version))
        {
            return Self::Refused(Some(version));
        }
        if version < gate::MIN_DATA_VERSION
            && root.iter().any(|(_, tag)| shows_old_item(tag, version))
        {
            return Self::Refused(Some(version));
        }
        if version < gate::FIRST_26_4_DATA_VERSION
            && plank_data::game_data::current() == plank_data::GameVersion::V26_4
        {
            upgrade::fix_items_tree(&mut root);
        }
        Self::Accepted(root)
    }

    /// Reads the saved data for the server start: a file of another version that would need a
    /// conversion stops it; any other unusable file is reported and kept.
    pub(super) fn load(path: &Path, id: &'static str) -> Result<Self, OpenError> {
        let found = Self::read(path, id);
        if let Self::Refused(Some(version)) = found {
            return Err(refusal(path, version));
        }
        found.warn_if_ignored(path);
        Ok(found)
    }

    /// The `data` compound of an accepted document.
    pub(super) fn data(&self) -> Option<&Compound> {
        match self {
            Self::Accepted(root) => root.compound("data"),
            _ => None,
        }
    }

    /// Warns about a refused or unreadable file, which is ignored and never rewritten this
    /// session (the §6 message for refused saved data).
    pub(super) fn warn_if_ignored(&self, path: &Path) {
        match self {
            Self::Refused(found) => warn!(
                "{} has DataVersion {}; it is ignored this session and never rewritten",
                path.display(),
                version_text(*found)
            ),
            Self::Unreadable(why) => warn!(
                "Cannot read {}: {why}; it is ignored this session and never rewritten",
                path.display()
            ),
            Self::Absent | Self::Accepted(_) => {}
        }
    }
}

/// Why the saved data at `file`, stored at `found`, stops the start.
pub(super) fn refusal(file: &Path, found: i32) -> OpenError {
    let file = file.to_path_buf();
    if found > gate::current_data_version() {
        OpenError::SavedDataTooNew { file, found }
    } else {
        OpenError::SavedDataNeedsConversion { file, found }
    }
}

/// The `DataVersion` at which the frames and banners of a map took their current keys.
const MAP_MARKS_VERSION: i32 = 3813;

/// The `DataVersion` at which the texts that name banners took their current form.
const TEXT_FORM_VERSION: i32 = 4292;

/// Whether the map `data`, saved at `version`, holds a frame or a banner in an older form: any
/// of them before the keys changed, then a banner with a name before the texts did.
fn holds_old_marks(data: &Compound, version: i32) -> bool {
    let marks = |key| data.list(key).unwrap_or_default();
    if version < MAP_MARKS_VERSION {
        !marks("frames").is_empty() || !marks("banners").is_empty()
    } else {
        version < TEXT_FORM_VERSION
            && marks("banners").iter().any(|banner| {
                banner
                    .as_compound()
                    .is_some_and(|banner| banner.contains_key("name"))
            })
    }
}

/// Item components whose stored form changed, each with the `DataVersion` of the change.
const CHANGED_COMPONENTS: [(&str, i32); 5] = [
    ("minecraft:pot_decorations", 4996),
    ("minecraft:block_entity_data", 5002),
    ("minecraft:swing_animation", 5007),
    ("minecraft:map_color", 5008),
    ("minecraft:block_transformer", 5014),
];

/// Whether a text inside `tag`, saved at `version`, shows a hover item stored in another form
/// than 26.3's.
fn shows_old_item(tag: &Tag, version: i32) -> bool {
    match tag {
        Tag::Compound(compound) => {
            compound.compound("hover_event").is_some_and(|hover| {
                hover.string("action") == Some("show_item") && item_changed_form(hover, version)
            }) || compound
                .iter()
                .any(|(_, value)| shows_old_item(value, version))
        }
        Tag::List(items) => items.iter().any(|item| shows_old_item(item, version)),
        _ => false,
    }
}

/// Whether the hover item `item`, saved at `version`, needs a data fix: before the 26.x layout
/// any component may, after it the ones listed and a few renamed names.
fn item_changed_form(item: &Compound, version: i32) -> bool {
    let components = item.compound("components");
    let changed = components.is_some_and(|components| {
        version < gate::LAYOUT_DATA_VERSION
            || CHANGED_COMPONENTS
                .iter()
                .any(|&(key, at)| version < at && components.contains_key(key))
            // Explorer maps became their own items.
            || version < 5008
                && components
                    .compound("minecraft:map_decorations")
                    .is_some_and(|decorations| decorations.contains_key("+"))
    });
    changed || item.iter().any(|(_, value)| holds_renamed(value, version))
}

/// Whether a string inside `tag` is a name renamed after `version`.
fn holds_renamed(tag: &Tag, version: i32) -> bool {
    match tag {
        Tag::String(name) => {
            version < 4541 && name == "minecraft:chain"
                || version < 4888 && name == "minecraft:nameplate_distance"
                || version < 5012 && name.ends_with("_explorer_map")
                || version < 5016 && name == "filled_map.buried_treasure"
        }
        Tag::Compound(compound) => compound
            .iter()
            .any(|(_, value)| holds_renamed(value, version)),
        Tag::List(items) => items.iter().any(|item| holds_renamed(item, version)),
        _ => false,
    }
}

/// A `DataVersion` for messages: the number, or `none` when absent.
pub(super) fn version_text(found: Option<i32>) -> String {
    found.map_or_else(|| "none".to_owned(), |v| v.to_string())
}

/// The file of the saved data `id` in `scope`.
///
/// Plank's ids are valid constants, so the layout always has a path for them; the error only
/// keeps this total.
pub(super) fn data_file(
    paths: &WorldPaths,
    scope: DataScope,
    id: &str,
) -> Result<PathBuf, OpenError> {
    paths
        .saved_data(scope, id)
        .ok_or_else(|| OpenError::UnreadableSavedData {
            path: paths.root().join("data"),
            reason: format!("'{id}' is not a valid saved data id"),
        })
}

/// The overworld's copy of the saved data `id` (Paper's layout).
pub(super) fn overworld_file(paths: &WorldPaths, id: &str) -> Result<PathBuf, OpenError> {
    data_file(paths, DataScope::Dimension(LevelId::OVERWORLD), id)
}

/// The root copy of the saved data `id` (vanilla's layout).
pub(super) fn root_file(paths: &WorldPaths, id: &str) -> Result<PathBuf, OpenError> {
    data_file(paths, DataScope::Root, id)
}

/// Whether the overworld has Paper's data (`paper/metadata`, `paper/level_overrides` and
/// `minecraft/world_gen_settings` as regular files), Paper's `hasCurrentPaperData`. Paper then
/// never looks at the root copies again, and neither does Plank.
pub(super) fn has_paper_data(paths: &WorldPaths) -> Result<bool, OpenError> {
    for id in [METADATA, LEVEL_OVERRIDES, WORLD_GEN_SETTINGS] {
        if !is_regular_file(&overworld_file(paths, id)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether `path` is a regular file (following links, like Java's `Files.isRegularFile`).
pub(super) fn is_regular_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

/// Wraps a saved-data payload as Plank writes it: `{DataVersion: 5023, data}`.
pub(super) fn wrap(data: Compound) -> Compound {
    Compound::new()
        .with("DataVersion", gate::current_data_version())
        .with("data", data)
}

// --- chunk tickets ---------------------------------------------------------------------------

/// The ticket level of a `portal` ticket (`addTicketWithRadius(PORTAL, _, 3)`: 33 − 3).
const PORTAL_TICKET_LEVEL: i32 = 30;
/// The ticket level of a `forced` ticket (`ChunkMap.FORCED_TICKET_LEVEL`: entity ticking).
const FORCED_TICKET_LEVEL: i32 = 31;

/// Whether a `tickets` entry is a `portal` ticket Plank holds (type `minecraft:portal`, ticket
/// level 30).
fn is_portal_ticket(entry: &Compound) -> bool {
    let portal = entry
        .string("type")
        .and_then(|name| Identifier::parse(name).ok())
        .is_some_and(|id| id.namespace() == "minecraft" && id.path() == "portal");
    portal && entry.int("level") == Some(PORTAL_TICKET_LEVEL)
}

/// Reads the `portal` tickets of a `chunk_tickets` document's `data` (vanilla's
/// `TicketStorage` codec: `tickets`, each with its `chunk_pos` int pair, `type`, `level` and
/// optional `ticks_left`, default 0). Other tickets and entries that do not decode are left
/// to the document.
pub(super) fn read_portal_tickets(data: &Compound) -> Vec<StoredPortalTicket> {
    data.list("tickets")
        .unwrap_or_default()
        .iter()
        .filter_map(|tag| match tag {
            Tag::Compound(entry) if is_portal_ticket(entry) => Some(entry),
            _ => None,
        })
        .filter_map(|entry| {
            let pos = entry.get("chunk_pos").and_then(int_stream)?;
            let [x, z] = pos[..] else {
                return None;
            };
            Some(StoredPortalTicket {
                chunk: ChunkPos::new(x, z),
                ticks_left: entry.long("ticks_left").unwrap_or(0),
            })
        })
        .collect()
}

/// Replaces the `portal` tickets of a `chunk_tickets` document's `data` with `tickets`, after
/// the other tickets it holds; the codec leaves out an empty list and a `ticks_left` of 0.
pub(super) fn write_portal_tickets(data: &mut Compound, tickets: &[StoredPortalTicket]) {
    let mut entries: Vec<Tag> = data
        .list("tickets")
        .unwrap_or_default()
        .iter()
        .filter(|tag| !matches!(tag, Tag::Compound(entry) if is_portal_ticket(entry)))
        .cloned()
        .collect();
    for ticket in tickets {
        let mut entry = Compound::new()
            .with(
                "chunk_pos",
                Tag::IntArray(vec![ticket.chunk.x, ticket.chunk.z]),
            )
            .with("type", "minecraft:portal")
            .with("level", PORTAL_TICKET_LEVEL);
        if ticket.ticks_left != 0 {
            entry.insert("ticks_left", ticket.ticks_left);
        }
        entries.push(Tag::Compound(entry));
    }
    if entries.is_empty() {
        data.remove("tickets");
    } else {
        data.insert("tickets", Tag::List(entries));
    }
}

/// Whether a `tickets` entry is a `forced` ticket Plank holds (type `minecraft:forced`, ticket
/// level 31).
fn is_forced_ticket(entry: &Compound) -> bool {
    let forced = entry
        .string("type")
        .and_then(|name| Identifier::parse(name).ok())
        .is_some_and(|id| id.namespace() == "minecraft" && id.path() == "forced");
    forced && entry.int("level") == Some(FORCED_TICKET_LEVEL)
}

/// Reads the `forced` chunk tickets of a `chunk_tickets` document's `data`: the chunk of each
/// entry of the `tickets` list Plank's forced type owns.
pub(super) fn read_forced_chunks(data: &Compound) -> Vec<ChunkPos> {
    data.list("tickets")
        .unwrap_or_default()
        .iter()
        .filter_map(|tag| match tag {
            Tag::Compound(entry) if is_forced_ticket(entry) => Some(entry),
            _ => None,
        })
        .filter_map(|entry| {
            let pos = entry.get("chunk_pos").and_then(int_stream)?;
            let [x, z] = pos[..] else {
                return None;
            };
            Some(ChunkPos::new(x, z))
        })
        .collect()
}

/// Replaces the `forced` tickets of a `chunk_tickets` document's `data` with `chunks`, after
/// the other tickets it holds (the codec leaves out an empty list).
pub(super) fn write_forced_chunks(data: &mut Compound, chunks: &[ChunkPos]) {
    let mut entries: Vec<Tag> = data
        .list("tickets")
        .unwrap_or_default()
        .iter()
        .filter(|tag| !matches!(tag, Tag::Compound(entry) if is_forced_ticket(entry)))
        .cloned()
        .collect();
    for chunk in chunks {
        entries.push(Tag::Compound(
            Compound::new()
                .with("chunk_pos", Tag::IntArray(vec![chunk.x, chunk.z]))
                .with("type", "minecraft:forced")
                .with("level", FORCED_TICKET_LEVEL),
        ));
    }
    if entries.is_empty() {
        data.remove("tickets");
    } else {
        data.insert("tickets", Tag::List(entries));
    }
}

// --- ender dragon fight ---------------------------------------------------------------------

/// Reads the `ender_dragon_fight` values from the document's `data`, as vanilla's codec does:
/// the three flags default to `true`, `false` and `false`, `respawn_time` to 0, and the
/// optional stage, UUIDs, location and gateway list are lenient (a value that does not decode
/// is absent).
pub(super) fn read_end_fight(data: &Compound) -> EndFightState {
    EndFightState {
        needs_state_scanning: data.boolean("needs_state_scanning").unwrap_or(true),
        dragon_killed: data.boolean("dragon_killed").unwrap_or(false),
        previously_killed: data.boolean("previously_killed").unwrap_or(false),
        respawn_stage: data
            .string("respawn_stage")
            .and_then(DragonRespawnStage::from_name),
        respawn_time: data.int("respawn_time").unwrap_or(0),
        dragon_uuid: data.get("dragon_uuid").and_then(uuid_tag),
        exit_portal_location: data
            .get("exit_portal_location")
            .and_then(int_stream)
            .and_then(|values| <[i32; 3]>::try_from(values).ok())
            .map(|[x, y, z]| BlockPos::new(x, y, z)),
        gateways: data
            .get("gateways")
            .and_then(int_stream)
            .unwrap_or_default(),
        respawn_crystals: data
            .get("respawn_crystals")
            .and_then(|tag| match tag {
                Tag::List(items) => items.iter().map(uuid_tag).collect(),
                _ => None,
            })
            .unwrap_or_default(),
    }
}

/// Merges the `ender_dragon_fight` values into the document's `data`. A key vanilla's codec
/// omits (the stage outside a ritual, the dragon's UUID before it exists, the exit portal
/// before it is known, an empty gateway or crystal list) is removed; the always present ones
/// (the flags and `respawn_time`) are written, in the codec's order for a new document.
pub(super) fn write_end_fight(data: &mut Compound, state: &EndFightState) {
    data.insert("needs_state_scanning", state.needs_state_scanning);
    data.insert("dragon_killed", state.dragon_killed);
    data.insert("previously_killed", state.previously_killed);
    match state.respawn_stage {
        Some(stage) => {
            data.insert("respawn_stage", stage.name());
        }
        None => {
            data.remove("respawn_stage");
        }
    }
    data.insert("respawn_time", state.respawn_time);
    match state.dragon_uuid {
        Some(uuid) => {
            data.insert("dragon_uuid", uuid_to_ints(uuid).to_vec());
        }
        None => {
            data.remove("dragon_uuid");
        }
    }
    match state.exit_portal_location {
        Some(pos) => {
            data.insert("exit_portal_location", vec![pos.x, pos.y, pos.z]);
        }
        None => {
            data.remove("exit_portal_location");
        }
    }
    if state.gateways.is_empty() {
        data.remove("gateways");
    } else {
        data.insert(
            "gateways",
            Tag::List(state.gateways.iter().map(|&g| Tag::Int(g)).collect()),
        );
    }
    if state.respawn_crystals.is_empty() {
        data.remove("respawn_crystals");
    } else {
        data.insert(
            "respawn_crystals",
            Tag::List(
                state
                    .respawn_crystals
                    .iter()
                    .map(|&uuid| Tag::IntArray(uuid_to_ints(uuid).to_vec()))
                    .collect(),
            ),
        );
    }
}

/// A UUID stored in vanilla's four-int form (`UUIDUtil.CODEC`), from an `IntArray` or a
/// numeric list.
fn uuid_tag(tag: &Tag) -> Option<Uuid> {
    let ints = int_stream(tag)?;
    let [a, b, c, d] = <[i32; 4]>::try_from(ints).ok()?;
    Some(uuid_from_ints([a, b, c, d]))
}

// --- world clocks ---------------------------------------------------------------------------

/// The `minecraft:world_clock` registry ids, in registry order (`overworld`, `the_end`).
pub(super) fn clock_ids() -> Vec<&'static str> {
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::registry::synced_registry("minecraft:world_clock").map_or_else(Vec::new, |r| {
        (0..r.len())
            .filter_map(|i| u32::try_from(i).ok().and_then(|i| r.entry(i)))
            .collect()
    })
}

/// Every registry clock, in registry order, read from a `world_clocks` `data` compound (R53).
/// A clock that is missing or does not decode as vanilla's `ClockState` starts from the
/// defaults, as vanilla's clock manager does.
pub(super) fn read_clocks(data: Option<&Compound>) -> Vec<ClockSnapshot> {
    clock_ids()
        .into_iter()
        .map(|id| {
            data.and_then(|d| d.compound(id))
                .and_then(|state| parse_clock(id, state))
                .unwrap_or_else(|| ClockSnapshot::new(id))
        })
        .collect()
}

/// One vanilla `ClockState`: `total_ticks` is required; `partial_tick` (default 0), `rate`
/// (default 1, must be positive) and `paused` (default false) are optional but must decode
/// when present.
fn parse_clock(id: &str, state: &Compound) -> Option<ClockSnapshot> {
    let total_ticks = state.long("total_ticks")?;
    let partial_tick = state.get("partial_tick").map_or(Some(0.0), Tag::to_float)?;
    let rate = state.get("rate").map_or(Some(1.0), Tag::to_float)?;
    // `ExtraCodecs.POSITIVE_FLOAT`: (0, Float.MAX_VALUE].
    if rate.is_nan() || rate <= 0.0 || rate.is_infinite() {
        return None;
    }
    let paused = state.get("paused").map_or(Some(false), Tag::to_bool)?;
    Some(ClockSnapshot {
        id: id.to_owned(),
        total_ticks,
        partial_tick,
        rate,
        paused,
    })
}

/// Writes clocks into a `world_clocks` `data` compound (R54): `total_ticks` always, the
/// optional fields only when they differ from vanilla's defaults (DFU `optionalFieldOf`, which
/// compares like Java's `Float.equals`, so `-0.0` and NaN are written). Unknown clocks and
/// unknown keys inside a clock are kept.
pub(super) fn write_clocks(data: &mut Compound, clocks: &[ClockSnapshot]) {
    for clock in clocks {
        let state = data.compound_entry(&clock.id);
        state.insert("total_ticks", clock.total_ticks);
        set_or_remove(
            state,
            "partial_tick",
            clock.partial_tick.to_bits() != 0.0f32.to_bits(),
            clock.partial_tick,
        );
        set_or_remove(
            state,
            "rate",
            clock.rate.to_bits() != 1.0f32.to_bits(),
            clock.rate,
        );
        set_or_remove(state, "paused", clock.paused, true);
    }
}

fn set_or_remove(compound: &mut Compound, key: &str, keep: bool, value: impl Into<Tag>) {
    if keep {
        compound.insert(key, value);
    } else {
        compound.remove(key);
    }
}

/// The `world_clocks` `data` of a new world: every registry clock at zero (R55), except that a
/// debug world starts at noon (vanilla moves the overworld clock to its `noon` time marker,
/// tick 6000 of the day).
pub(super) fn new_world_clocks(debug: bool) -> Compound {
    let mut data = Compound::new();
    for id in clock_ids() {
        let ticks = if debug && id == "minecraft:overworld" {
            DEBUG_WORLD_NOON
        } else {
            0
        };
        data.insert(id, Compound::new().with("total_ticks", ticks));
    }
    data
}

/// The overworld clock's `noon` time marker, where a new debug world starts.
const DEBUG_WORLD_NOON: i64 = 6000;

/// Vanilla's `setupDebugLevel`, which only a new debug world runs: peaceful and locked
/// difficulty, spectator mode and no weather cycle. The other presets keep what is configured.
pub(super) fn new_world_difficulty(options: &NewWorldOptions) -> DifficultySettings {
    if options.preset == WorldPreset::Debug {
        DifficultySettings {
            difficulty: Difficulty::Peaceful,
            hardcore: options.hardcore,
            locked: true,
        }
    } else {
        DifficultySettings {
            difficulty: options.difficulty,
            hardcore: options.hardcore,
            locked: false,
        }
    }
}

/// The default game mode of a new world: spectator for a debug world.
pub(super) fn new_world_game_mode(options: &NewWorldOptions) -> GameMode {
    if options.preset == WorldPreset::Debug {
        GameMode::Spectator
    } else {
        options.game_mode
    }
}

/// The `game_rules` `data` of a new world, when it needs the file: a debug world turns
/// `advance_weather` off.
pub(super) fn new_world_game_rules(options: &NewWorldOptions) -> Option<Compound> {
    (options.preset == WorldPreset::Debug).then(|| {
        let mut data = Compound::new();
        write_game_rules(
            &mut data,
            &[("advance_weather".to_owned(), GameRuleSetting::Bool(false))],
        );
        data
    })
}

// --- game rules -----------------------------------------------------------------------------

/// The stored values of every rule in the `minecraft:game_rule` registry, read from a
/// `game_rules` `data` compound (R53). Keys are `minecraft:<name>` (vanilla's `byNameCodec`
/// also accepts the bare name). Booleans are read like `Codec.BOOL` on NBT (any number,
/// `byte != 0`); integers must be numeric and within the rule's bounds
/// (`Codec.intRange`). A missing or undecodable value is left out, so the rule starts at its
/// default; keys of rules the registry does not know are ignored here and kept in the
/// document on save.
pub(super) fn read_game_rules(data: Option<&Compound>) -> Vec<(String, GameRuleSetting)> {
    let Some(data) = data else {
        return Vec::new();
    };
    RULE_TABLE
        .iter()
        .filter_map(|rule| {
            let tag = data
                .get(&format!("minecraft:{}", rule.name))
                .or_else(|| data.get(rule.name))?;
            let value = match rule.value {
                GameRuleValue::Bool(_) => GameRuleSetting::Bool(tag.to_bool()?),
                GameRuleValue::Int { min, max, .. } => {
                    // Only integral tags: `Codec.INT` reads `intValue()` of any number, and
                    // the range check then applies.
                    let value = tag.to_int()?;
                    if !(min..=max).contains(&value) {
                        return None;
                    }
                    GameRuleSetting::Int(value)
                }
            };
            Some((rule.name.to_owned(), value))
        })
        .collect()
}

/// Writes rules into a `game_rules` `data` compound (R54) as vanilla stores them
/// (`minecraft:<name>`, bytes for booleans, ints for integers). A bare-name key of the same
/// rule is replaced; every other key is kept.
pub(super) fn write_game_rules(data: &mut Compound, rules: &[(String, GameRuleSetting)]) {
    for (name, value) in rules {
        let path = name.strip_prefix("minecraft:").unwrap_or(name);
        data.remove(path);
        let key = format!("minecraft:{path}");
        match *value {
            GameRuleSetting::Bool(value) => {
                data.insert(&key, value);
            }
            GameRuleSetting::Int(value) => {
                data.insert(&key, value);
            }
        }
    }
}

// --- weather --------------------------------------------------------------------------------

/// The weather of a `weather` `data` compound (vanilla `WeatherData.CODEC`): all five fields
/// are required; anything that does not decode means vanilla's defaults (all zero / false).
pub(super) fn read_weather(data: Option<&Compound>) -> WeatherSnapshot {
    data.and_then(|data| {
        Some(WeatherSnapshot {
            clear_weather_time: data.int("clear_weather_time")?,
            rain_time: data.int("rain_time")?,
            thunder_time: data.int("thunder_time")?,
            raining: data.boolean("raining")?,
            thundering: data.boolean("thundering")?,
        })
    })
    .unwrap_or_default()
}

/// Writes the weather into a `weather` `data` compound, keeping unknown keys.
pub(super) fn write_weather(data: &mut Compound, weather: &WeatherSnapshot) {
    data.insert("clear_weather_time", weather.clear_weather_time);
    data.insert("rain_time", weather.rain_time);
    data.insert("thunder_time", weather.thunder_time);
    data.insert("raining", weather.raining);
    data.insert("thundering", weather.thundering);
}

// --- other values ---------------------------------------------------------------------------

/// The world border of a `world_border` `data` compound (vanilla `WorldBorder.Settings`):
/// every field is required and the centre must lie within ±29,999,984; anything else fails
/// the codec, and the level then starts with [`BorderSettings::DEFAULT`] like vanilla.
pub(super) fn read_border(data: Option<&Compound>) -> BorderSettings {
    const MAX_CENTER: f64 = 29_999_984.0;
    let centre = |value: f64| (-MAX_CENTER..=MAX_CENTER).contains(&value).then_some(value);
    data.and_then(|data| {
        Some(BorderSettings {
            center_x: centre(data.double("center_x")?)?,
            center_z: centre(data.double("center_z")?)?,
            damage_per_block: data.double("damage_per_block")?,
            safe_zone: data.double("safe_zone")?,
            warning_blocks: data.int("warning_blocks")?,
            warning_time: data.int("warning_time")?,
            size: data.double("size")?,
            lerp_time: data.long("lerp_time")?,
            lerp_target: data.double("lerp_target")?,
        })
    })
    .unwrap_or_default()
}

/// Writes a world border into a `world_border` `data` compound (vanilla `WorldBorder.Settings`
/// codec, every field), keeping unknown keys.
pub(super) fn write_border(data: &mut Compound, border: &BorderSettings) {
    data.insert("center_x", border.center_x);
    data.insert("center_z", border.center_z);
    data.insert("damage_per_block", border.damage_per_block);
    data.insert("safe_zone", border.safe_zone);
    data.insert("warning_blocks", border.warning_blocks);
    data.insert("warning_time", border.warning_time);
    data.insert("size", border.size);
    data.insert("lerp_time", border.lerp_time);
    data.insert("lerp_target", border.lerp_target);
}

/// The world UUID of a `paper:metadata` `data` compound (`uuid` as four ints, vanilla
/// `UUIDUtil.CODEC`).
pub(super) fn metadata_uuid(metadata: &Compound) -> Option<Uuid> {
    let ints = int_stream(metadata.get("uuid")?)?;
    let [a, b, c, d] = <[i32; 4]>::try_from(ints).ok()?;
    Some(uuid_from_ints([a, b, c, d]))
}

/// The `paper:metadata` `data` of a world with `uuid`.
pub(super) fn metadata_for(uuid: Uuid) -> Compound {
    Compound::new().with("uuid", uuid_to_ints(uuid).to_vec())
}

/// A UUID from vanilla's four-int form (most significant first).
pub(super) fn uuid_from_ints(ints: [i32; 4]) -> Uuid {
    let half = |high: i32, low: i32| {
        (u64::from(high.cast_unsigned()) << 32) | u64::from(low.cast_unsigned())
    };
    Uuid::from_u64_pair(half(ints[0], ints[1]), half(ints[2], ints[3]))
}

/// A UUID in vanilla's four-int form.
#[allow(clippy::cast_possible_truncation)] // splitting 64-bit halves into their 32-bit words
pub(super) fn uuid_to_ints(uuid: Uuid) -> [i32; 4] {
    let (most, least) = uuid.as_u64_pair();
    [
        (most >> 32) as u32,
        most as u32,
        (least >> 32) as u32,
        least as u32,
    ]
    .map(u32::cast_signed)
}

/// The values of a `difficulty_settings` compound (vanilla `LevelSettings.DifficultySettings`):
/// all three fields are required.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DifficultySettings {
    pub(super) difficulty: Difficulty,
    pub(super) hardcore: bool,
    pub(super) locked: bool,
}

impl DifficultySettings {
    /// Vanilla's default when the stored settings do not decode: normal, not hardcore, not
    /// locked.
    pub(super) const DEFAULT: Self = Self {
        difficulty: Difficulty::Normal,
        hardcore: false,
        locked: false,
    };

    /// Decodes `difficulty_settings` from `parent`.
    pub(super) fn read(parent: &Compound) -> Option<Self> {
        let settings = parent.compound("difficulty_settings")?;
        Some(Self {
            difficulty: Difficulty::from_name(settings.string("difficulty")?)?,
            hardcore: settings.boolean("hardcore")?,
            locked: settings.boolean("locked")?,
        })
    }

    /// The stored form.
    pub(super) fn to_compound(self) -> Compound {
        Compound::new()
            .with("difficulty", self.difficulty.name())
            .with("hardcore", self.hardcore)
            .with("locked", self.locked)
    }
}

/// Decodes a spawn compound: `pos` (three ints), `yaw` in [-180, 180] and `pitch` in
/// [-90, 90], plus a valid `dimension` id when `with_dimension` (vanilla
/// `LevelData.RespawnData.CODEC` in `level.dat`; Paper's `RespawnData.CODEC` in
/// `level_overrides` has no dimension). Any invalid field invalidates the whole spawn, as the
/// codecs do. The angles are normalized like Paper's `RespawnData.normalized()`.
pub(super) fn read_spawn(spawn: &Compound, with_dimension: bool) -> Option<SpawnPoint> {
    let [x, y, z] = <[i32; 3]>::try_from(int_stream(spawn.get("pos")?)?).ok()?;
    let yaw = spawn.float("yaw")?;
    let pitch = spawn.float("pitch")?;
    if !(-180.0..=180.0).contains(&yaw) || !(-90.0..=90.0).contains(&pitch) {
        return None;
    }
    if with_dimension {
        Identifier::parse(spawn.string("dimension")?).ok()?;
    }
    Some(SpawnPoint {
        pos: BlockPos::new(x, y, z),
        yaw: wrap_degrees(yaw),
        pitch: pitch.clamp(-90.0, 90.0),
        ..Default::default()
    })
}

/// The spawn's dimension id as stored in `level.dat` (`None` when the spawn does not decode).
pub(super) fn spawn_dimension(spawn: &Compound) -> Option<String> {
    read_spawn(spawn, true)?;
    Identifier::parse(spawn.string("dimension")?)
        .ok()
        .map(|id| id.as_str().to_owned())
}

/// The spawn compound Paper stores in `level_overrides` (no dimension).
pub(super) fn spawn_compound(spawn: SpawnPoint) -> Compound {
    Compound::new()
        .with("pos", vec![spawn.pos.x, spawn.pos.y, spawn.pos.z])
        .with("yaw", spawn.yaw)
        .with("pitch", spawn.pitch)
}

/// Vanilla's `Mth.wrapDegrees(float)`: the angle in [-180, 180).
pub(super) fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// A numeric collection as ints, like `NbtOps.getIntStream`: an `IntArray`, or a `List`,
/// `ByteArray` or `LongArray` of numbers converted with Java's `intValue()`.
#[allow(clippy::cast_possible_truncation)] // Java's `(int) long` keeps the low bits
fn int_stream(tag: &Tag) -> Option<Vec<i32>> {
    match tag {
        Tag::IntArray(values) => Some(values.clone()),
        Tag::ByteArray(values) => Some(values.iter().map(|&v| i32::from(v)).collect()),
        Tag::LongArray(values) => Some(values.iter().map(|&v| v as i32).collect()),
        Tag::List(items) => items.iter().map(Tag::to_int).collect(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M12 Q3: `portal` tickets round-trip; other tickets (a `forced` one) are kept.
    #[test]
    fn portal_tickets_round_trip_and_keep_the_others() {
        let forced = Compound::new()
            .with("chunk_pos", Tag::IntArray(vec![1, 2]))
            .with("type", "minecraft:forced")
            .with("level", 31);
        let old_portal = Compound::new()
            .with("chunk_pos", Tag::IntArray(vec![9, 9]))
            .with("type", "portal")
            .with("level", 30)
            .with("ticks_left", 5_i64);
        let mut data = Compound::new().with(
            "tickets",
            Tag::List(vec![
                Tag::Compound(forced.clone()),
                Tag::Compound(old_portal),
            ]),
        );
        assert_eq!(
            read_portal_tickets(&data),
            vec![StoredPortalTicket {
                chunk: ChunkPos::new(9, 9),
                ticks_left: 5
            }]
        );
        let tickets = [
            StoredPortalTicket {
                chunk: ChunkPos::new(-3, 4),
                ticks_left: 120,
            },
            StoredPortalTicket {
                chunk: ChunkPos::new(0, 0),
                ticks_left: 0,
            },
        ];
        write_portal_tickets(&mut data, &tickets);
        assert_eq!(read_portal_tickets(&data), tickets);
        let list = data.list("tickets").unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0], Tag::Compound(forced));
        let Tag::Compound(last) = &list[2] else {
            panic!("a compound");
        };
        assert_eq!(last.long("ticks_left"), None, "0 is left out");
        write_portal_tickets(&mut data, &[]);
        assert_eq!(data.list("tickets").unwrap().len(), 1);
    }

    /// The `forced` tickets of `/forceload` round-trip beside the `portal` ones.
    #[test]
    fn forced_chunks_round_trip_and_keep_the_portals() {
        let mut data = Compound::new();
        write_portal_tickets(
            &mut data,
            &[StoredPortalTicket {
                chunk: ChunkPos::new(9, 9),
                ticks_left: 5,
            }],
        );
        let forced = [ChunkPos::new(1, 2), ChunkPos::new(-3, 4)];
        write_forced_chunks(&mut data, &forced);
        assert_eq!(read_forced_chunks(&data), forced);
        assert_eq!(read_portal_tickets(&data).len(), 1);
        // A ticket of another level (entity ticking is 31) is left alone.
        let list = data.list("tickets").unwrap();
        assert_eq!(list.len(), 3);
        let Tag::Compound(entry) = &list[1] else {
            panic!("a compound");
        };
        assert_eq!(entry.string("type"), Some("minecraft:forced"));
        assert_eq!(entry.int("level"), Some(FORCED_TICKET_LEVEL));
        write_forced_chunks(&mut data, &[]);
        assert!(read_forced_chunks(&data).is_empty());
        assert_eq!(read_portal_tickets(&data).len(), 1);
    }

    /// The border writes every setting the vanilla codec stores and reads back.
    #[test]
    fn border_round_trips_through_its_document() {
        let border = BorderSettings {
            center_x: 12.5,
            center_z: -7.25,
            damage_per_block: 0.35,
            safe_zone: 2.5,
            warning_blocks: 9,
            warning_time: 42,
            size: 1234.5,
            lerp_time: 60,
            lerp_target: 500.0,
        };
        let mut data = Compound::new().with("kept", 1i32);
        write_border(&mut data, &border);
        assert_eq!(read_border(Some(&data)), border);
        assert_eq!(data.int("kept"), Some(1), "unknown keys survive");
        // A missing or incomplete document is vanilla's default.
        assert_eq!(read_border(None), BorderSettings::DEFAULT);
        assert_eq!(read_border(Some(&Compound::new())), BorderSettings::DEFAULT);
    }

    #[test]
    fn every_id_has_a_path_in_both_layouts() {
        let paths = WorldPaths::new("w");
        for id in [
            WORLD_GEN_SETTINGS,
            WORLD_CLOCKS,
            GAME_RULES,
            WEATHER,
            SCHEDULED_EVENTS,
            WANDERING_TRADER,
            METADATA,
            LEVEL_OVERRIDES,
            CHUNK_TICKETS,
            WORLD_BORDER,
        ] {
            assert!(overworld_file(&paths, id).is_ok(), "{id}");
            assert!(root_file(&paths, id).is_ok(), "{id}");
        }
        assert!(data_file(&paths, DataScope::Root, "a:../b").is_err());
    }

    #[test]
    fn saved_doc_states() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.dat");
        assert_eq!(SavedDoc::read(&path, GAME_RULES), SavedDoc::Absent);

        let doc = wrap(Compound::new().with("a", 1i32));
        fs::write(&path, nbt_file::encode_gzip_nbt(&doc).unwrap()).unwrap();
        let read = SavedDoc::read(&path, GAME_RULES);
        assert_eq!(read, SavedDoc::Accepted(doc.clone()));
        assert_eq!(read.data(), doc.compound("data"));

        // Raw NBT is accepted too (vanilla's SavedDataStorage).
        fs::write(&path, plank_nbt::to_file_bytes("", &doc).unwrap()).unwrap();
        assert_eq!(SavedDoc::read(&path, GAME_RULES), SavedDoc::Accepted(doc));

        let old = Compound::new()
            .with("DataVersion", 4671i32)
            .with("data", Compound::new());
        fs::write(&path, nbt_file::encode_gzip_nbt(&old).unwrap()).unwrap();
        assert_eq!(
            SavedDoc::read(&path, GAME_RULES),
            SavedDoc::Refused(Some(4671))
        );
        let unversioned = Compound::new().with("data", Compound::new());
        fs::write(&path, nbt_file::encode_gzip_nbt(&unversioned).unwrap()).unwrap();
        assert_eq!(SavedDoc::read(&path, GAME_RULES), SavedDoc::Refused(None));

        let no_data = Compound::new().with("DataVersion", 5023i32);
        fs::write(&path, nbt_file::encode_gzip_nbt(&no_data).unwrap()).unwrap();
        assert!(matches!(
            SavedDoc::read(&path, GAME_RULES),
            SavedDoc::Unreadable(_)
        ));
        fs::write(&path, b"garbage").unwrap();
        assert!(matches!(
            SavedDoc::read(&path, GAME_RULES),
            SavedDoc::Unreadable(_)
        ));
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(matches!(
            SavedDoc::read(&path, GAME_RULES),
            SavedDoc::Unreadable(_)
        ));
        assert_eq!(SavedDoc::Unreadable(String::new()).data(), None);
    }

    #[test]
    fn version_texts() {
        assert_eq!(version_text(Some(4903)), "4903");
        assert_eq!(version_text(None), "none");
    }

    #[test]
    #[allow(clippy::float_cmp)] // exact stored values
    fn clocks_read_with_vanilla_defaults() {
        plank_mojang::testing::install_registries().expect("official server jar");
        assert_eq!(clock_ids(), ["minecraft:overworld", "minecraft:the_end"]);
        let data = Compound::new()
            .with(
                "minecraft:overworld",
                Compound::new()
                    .with("total_ticks", 1000i64)
                    .with("partial_tick", 0.5f32)
                    .with("rate", 0.3f32)
                    .with("paused", 1i8),
            )
            .with("plank:unknown", Compound::new().with("total_ticks", 5i64));
        let clocks = read_clocks(Some(&data));
        assert_eq!(clocks.len(), 2);
        assert_eq!(
            clocks[0],
            ClockSnapshot {
                id: "minecraft:overworld".to_owned(),
                total_ticks: 1000,
                partial_tick: 0.5,
                rate: 0.3,
                paused: true,
            }
        );
        // Missing: defaults.
        assert_eq!(clocks[1], ClockSnapshot::new("minecraft:the_end"));
        assert_eq!(
            read_clocks(None),
            [
                ClockSnapshot::new("minecraft:overworld"),
                ClockSnapshot::new("minecraft:the_end")
            ]
        );

        // Entries that do not decode start from the defaults.
        for broken in [
            Compound::new(),
            Compound::new().with("total_ticks", "1"),
            Compound::new()
                .with("total_ticks", 1i64)
                .with("rate", 0.0f32),
            Compound::new()
                .with("total_ticks", 1i64)
                .with("rate", -1.0f32),
            Compound::new()
                .with("total_ticks", 1i64)
                .with("rate", f32::NAN),
            Compound::new()
                .with("total_ticks", 1i64)
                .with("partial_tick", "x"),
            Compound::new()
                .with("total_ticks", 1i64)
                .with("paused", "x"),
        ] {
            let data = Compound::new().with("minecraft:overworld", broken.clone());
            assert_eq!(
                read_clocks(Some(&data))[0],
                ClockSnapshot::new("minecraft:overworld"),
                "{broken:?}"
            );
        }
        // Numbers are read leniently.
        let lenient = Compound::new().with(
            "minecraft:overworld",
            Compound::new().with("total_ticks", 7i32).with("rate", 2i32),
        );
        let clock = &read_clocks(Some(&lenient))[0];
        assert_eq!((clock.total_ticks, clock.rate), (7, 2.0));
    }

    #[test]
    fn clocks_write_only_non_default_fields() {
        let mut data = Compound::new()
            .with(
                "minecraft:overworld",
                Compound::new()
                    .with("total_ticks", 1i64)
                    .with("partial_tick", 0.5f32)
                    .with("rate", 2.0f32)
                    .with("paused", true)
                    .with("plank:extra", 3i32),
            )
            .with("plank:unknown", Compound::new().with("total_ticks", 5i64));
        let unknown = data.get("plank:unknown").cloned();
        write_clocks(
            &mut data,
            &[
                ClockSnapshot {
                    total_ticks: 600,
                    ..ClockSnapshot::new("minecraft:overworld")
                },
                ClockSnapshot {
                    total_ticks: 9,
                    partial_tick: -0.0,
                    rate: 0.25,
                    paused: true,
                    id: "minecraft:the_end".to_owned(),
                },
            ],
        );
        assert_eq!(
            data.compound("minecraft:overworld"),
            Some(
                &Compound::new()
                    .with("total_ticks", 600i64)
                    .with("plank:extra", 3i32)
            )
        );
        assert_eq!(
            data.compound("minecraft:the_end"),
            Some(
                &Compound::new()
                    .with("total_ticks", 9i64)
                    .with("partial_tick", -0.0f32)
                    .with("rate", 0.25f32)
                    .with("paused", true)
            )
        );
        assert_eq!(data.get("plank:unknown").cloned(), unknown);

        let mut nan = Compound::new();
        write_clocks(
            &mut nan,
            &[ClockSnapshot {
                partial_tick: f32::NAN,
                rate: f32::NAN,
                ..ClockSnapshot::new("minecraft:overworld")
            }],
        );
        let state = nan.compound("minecraft:overworld").unwrap();
        assert!(state.float("partial_tick").unwrap().is_nan());
        assert!(state.float("rate").unwrap().is_nan());
        assert!(!state.contains_key("paused"));
    }

    #[test]
    fn new_world_clocks_are_at_zero() {
        plank_mojang::testing::install_registries().expect("official server jar");
        assert_eq!(
            new_world_clocks(false),
            Compound::new()
                .with(
                    "minecraft:overworld",
                    Compound::new().with("total_ticks", 0i64)
                )
                .with(
                    "minecraft:the_end",
                    Compound::new().with("total_ticks", 0i64)
                )
        );
    }

    #[test]
    fn game_rules_read_known_rules_with_vanilla_codecs() {
        assert!(read_game_rules(None).is_empty());
        assert!(read_game_rules(Some(&Compound::new())).is_empty());
        let data = Compound::new()
            .with("minecraft:advance_time", 0i8)
            .with("pvp", 1i32)
            .with("minecraft:random_tick_speed", 10i32)
            // Below the minimum of 0: left out (default).
            .with("minecraft:max_entity_cramming", -1i32)
            // Not numeric: left out.
            .with("minecraft:keep_inventory", "true")
            .with("example:custom", 1i8);
        let rules = read_game_rules(Some(&data));
        assert_eq!(
            rules,
            [
                ("advance_time".to_owned(), GameRuleSetting::Bool(false)),
                ("pvp".to_owned(), GameRuleSetting::Bool(true)),
                ("random_tick_speed".to_owned(), GameRuleSetting::Int(10)),
            ]
        );
    }

    #[test]
    fn game_rules_write_keeps_unknown_keys_and_replaces_bare_names() {
        let mut data = Compound::new()
            .with("example:custom", 7i32)
            .with("pvp", 0i8)
            .with("minecraft:advance_time", 1i8);
        write_game_rules(
            &mut data,
            &[
                ("advance_time".to_owned(), GameRuleSetting::Bool(false)),
                ("pvp".to_owned(), GameRuleSetting::Bool(true)),
                ("random_tick_speed".to_owned(), GameRuleSetting::Int(5)),
            ],
        );
        assert_eq!(
            data,
            Compound::new()
                .with("example:custom", 7i32)
                .with("minecraft:advance_time", false)
                .with("minecraft:pvp", true)
                .with("minecraft:random_tick_speed", 5i32)
        );
        assert_eq!(read_game_rules(Some(&data)).len(), 3);
    }

    #[test]
    fn weather_needs_every_field() {
        let weather = WeatherSnapshot {
            clear_weather_time: 5,
            rain_time: 6,
            thunder_time: 7,
            raining: true,
            thundering: false,
        };
        let mut data = Compound::new().with("extra", 1i8);
        write_weather(&mut data, &weather);
        assert_eq!(read_weather(Some(&data)), weather);
        assert_eq!(data.get("extra"), Some(&Tag::Byte(1)));
        data.remove("thundering");
        assert_eq!(read_weather(Some(&data)), WeatherSnapshot::default());
        assert_eq!(read_weather(None), WeatherSnapshot::default());
    }

    #[test]
    fn uuids_use_vanillas_int_form() {
        let uuid = Uuid::parse_str("c56c6bc4-95b6-4870-a54c-0a81c3b0d62d").unwrap();
        let ints = [-982_750_268, -1_783_216_016, -1_521_743_231, -1_011_821_011];
        assert_eq!(uuid_to_ints(uuid), ints);
        assert_eq!(uuid_from_ints(ints), uuid);
        assert_eq!(metadata_uuid(&metadata_for(uuid)), Some(uuid));
        let as_list = Compound::new().with(
            "uuid",
            Tag::List(ints.iter().map(|&i| Tag::Int(i)).collect()),
        );
        assert_eq!(metadata_uuid(&as_list), Some(uuid));
        assert_eq!(
            metadata_uuid(&Compound::new().with("uuid", vec![1, 2, 3])),
            None
        );
        assert_eq!(metadata_uuid(&Compound::new().with("uuid", "x")), None);
        assert_eq!(metadata_uuid(&Compound::new()), None);
    }

    #[test]
    fn difficulty_settings_need_all_three_fields() {
        let full = DifficultySettings {
            difficulty: Difficulty::Hard,
            hardcore: true,
            locked: false,
        };
        let parent = Compound::new().with("difficulty_settings", full.to_compound());
        assert_eq!(DifficultySettings::read(&parent), Some(full));
        for broken in [
            Compound::new()
                .with("difficulty", "hard")
                .with("hardcore", 1i8),
            Compound::new()
                .with("difficulty", "HARD")
                .with("hardcore", 1i8)
                .with("locked", 0i8),
            Compound::new()
                .with("difficulty", 3i32)
                .with("hardcore", 1i8)
                .with("locked", 0i8),
        ] {
            let parent = Compound::new().with("difficulty_settings", broken);
            assert_eq!(DifficultySettings::read(&parent), None);
        }
        assert_eq!(DifficultySettings::read(&Compound::new()), None);
    }

    #[test]
    #[allow(clippy::float_cmp)] // exact normalized angles
    fn spawns_decode_like_the_codecs() {
        let spawn = |pos: Tag, yaw: f32, pitch: f32| {
            Compound::new()
                .with("pos", pos)
                .with("yaw", yaw)
                .with("pitch", pitch)
        };
        let ok = spawn(Tag::IntArray(vec![1, -60, 2]), 90.0, 10.0);
        assert_eq!(
            read_spawn(&ok, false),
            Some(SpawnPoint {
                pos: BlockPos::new(1, -60, 2),
                yaw: 90.0,
                pitch: 10.0,
                ..Default::default()
            })
        );
        // level.dat's spawn also needs a dimension.
        assert_eq!(read_spawn(&ok, true), None);
        let with_dimension = ok.clone().with("dimension", "minecraft:overworld");
        assert!(read_spawn(&with_dimension, true).is_some());
        assert_eq!(
            spawn_dimension(&with_dimension).as_deref(),
            Some("minecraft:overworld")
        );
        assert_eq!(
            spawn_dimension(&ok.clone().with("dimension", "the_nether")).as_deref(),
            Some("minecraft:the_nether")
        );
        assert_eq!(
            spawn_dimension(&ok.clone().with("dimension", "Bad Id")),
            None
        );

        // 180 wraps to -180, as Paper normalizes it.
        let edge = spawn(Tag::IntArray(vec![0, 0, 0]), 180.0, -90.0);
        assert_eq!(read_spawn(&edge, false).unwrap().yaw, -180.0);

        let list_pos = spawn(
            Tag::List(vec![Tag::Int(4), Tag::Short(5), Tag::Long(6)]),
            0.0,
            0.0,
        );
        assert_eq!(
            read_spawn(&list_pos, false).unwrap().pos,
            BlockPos::new(4, 5, 6)
        );

        for broken in [
            spawn(Tag::IntArray(vec![0, 0]), 0.0, 0.0),
            spawn(Tag::from("0 0 0"), 0.0, 0.0),
            spawn(Tag::IntArray(vec![0, 0, 0]), 181.0, 0.0),
            spawn(Tag::IntArray(vec![0, 0, 0]), 0.0, 90.5),
            spawn(Tag::IntArray(vec![0, 0, 0]), f32::NAN, 0.0),
            Compound::new()
                .with("pos", vec![0, 0, 0])
                .with("yaw", 0.0f32),
        ] {
            assert_eq!(read_spawn(&broken, false), None, "{broken:?}");
        }

        let point = read_spawn(&ok, false).unwrap();
        assert_eq!(read_spawn(&spawn_compound(point), false), Some(point));
    }

    #[test]
    #[allow(clippy::float_cmp)] // exact results of the vanilla formula
    fn wrap_degrees_matches_vanilla() {
        assert_eq!(wrap_degrees(0.0), 0.0);
        assert_eq!(wrap_degrees(179.0), 179.0);
        assert_eq!(wrap_degrees(180.0), -180.0);
        assert_eq!(wrap_degrees(-180.0), -180.0);
        assert_eq!(wrap_degrees(540.0), -180.0);
        assert_eq!(wrap_degrees(725.0), 5.0);
        assert_eq!(wrap_degrees(-190.0), 170.0);
    }
}
