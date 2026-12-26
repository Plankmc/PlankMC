//! Level data exchanged with storage: what an opened world tells the application, and what the
//! application asks storage to save.
//!
//! The raw level documents (`level.dat`, the saved-data files) stay inside the storage adapter,
//! which preserves every key it does not own. The application only sees and sends the values it
//! owns.

use plank_types::{BlockPos, ChunkPos, Difficulty, GameMode};
use uuid::Uuid;

use crate::LevelId;

/// Everything the application needs from an opened world.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent stored flags, not a state machine
pub struct WorldInfo {
    /// The world's `LevelName` (log text, `level.dat`).
    pub level_name: String,
    /// Whether this start created the world (only a freshly created world is pregenerated).
    pub created: bool,
    /// The world seed.
    pub seed: i64,
    /// The stored generator of every vanilla level stem in `world_gen_settings`, in level
    /// order. The overworld is always present; a level whose stem is missing is not listed
    /// (vanilla then has no such level). Stems that name no vanilla level are not listed.
    pub dimensions: Vec<(LevelId, StoredGenerator)>,
    /// The per-level saved data of every listed level other than the overworld, in level
    /// order (the overworld's values are the fields of this struct).
    pub levels: Vec<LevelData>,
    /// The world spawn.
    pub spawn: SpawnPoint,
    /// Whether the overworld is initialised: its spawn search has stored a result. `true`
    /// for a world that does not say (vanilla's default).
    pub initialized: bool,
    /// The game time in ticks.
    pub game_time: i64,
    /// The world clocks, in `minecraft:world_clock` registry order.
    pub clocks: Vec<ClockSnapshot>,
    /// The stored values of the game rules Plank knows, keyed by registry path (e.g.
    /// `advance_time`), in `minecraft:game_rule` registry order. Rules that are missing or
    /// whose stored value does not decode are absent (they start at their default); rules the
    /// registry does not know are not listed but stay in the stored document.
    pub game_rules: Vec<(String, GameRuleSetting)>,
    /// The stored weather (vanilla `WeatherData`).
    pub weather: WeatherSnapshot,
    /// The world difficulty.
    pub difficulty: Difficulty,
    /// Whether the difficulty is locked.
    pub difficulty_locked: bool,
    /// Whether the world is hardcore.
    pub hardcore: bool,
    /// The overworld's UUID (Paper's `paper/metadata`), if known; players saved with another
    /// world UUID came from another world.
    pub world_uuid: Option<Uuid>,
    /// The overworld's world border (its `world_border` saved data).
    pub border: BorderSettings,
    /// The overworld's stored `portal` chunk tickets (M12 Q3).
    pub portal_tickets: Vec<StoredPortalTicket>,
    /// The overworld's stored `forced` chunk tickets (`/forceload`): they stay loaded and
    /// ticking until removed.
    pub forced_chunks: Vec<ChunkPos>,
    /// The overworld's stored `minecraft:raids` data compound (M11e), when the file exists and
    /// was readable. A refused or unreadable file reads as `None` and is never written.
    pub raids: Option<plank_nbt::Compound>,
    /// The overworld's `minecraft:wandering_trader` data compound, when the file exists and
    /// was readable. A refused or unreadable file reads as `None` and is never written.
    pub wandering_trader: Option<plank_nbt::Compound>,
    /// The root `minecraft:scoreboard` data compound, when the file exists and was readable.
    /// A refused or unreadable file reads as `None` and is never written.
    pub scoreboard: Option<plank_nbt::Compound>,
    /// The command storage documents read at open: `namespace -> contents` (vanilla's
    /// `command_storage_<namespace>.dat`, each holding `{path: compound}`).
    pub command_storage: Vec<(String, plank_nbt::Compound)>,
    /// The server-wide saved maps (`maps/<id>` saved data, one store for every level): the
    /// map id and the document's `data` compound, in id order.
    pub maps: Vec<(i32, plank_nbt::Compound)>,
    /// The last map id handed out (the `maps/last_id` saved data; -1 when none).
    pub last_map_id: i32,
    /// The `custom_boss_events` saved-data `data` compound (the custom boss bars), when it
    /// exists and was readable; older worlds kept it as `level.dat`'s `CustomBossEvents`.
    pub custom_boss_events: Option<plank_nbt::Compound>,
    /// The root `minecraft:stopwatches` saved-data `data` compound, when the file exists and
    /// was readable. A refused or unreadable file reads as `None` and is never written.
    pub stopwatches: Option<plank_nbt::Compound>,
    /// The root `minecraft:random_sequences` saved-data `data` compound, when the file exists
    /// and can be read.
    pub random_sequences: Option<plank_nbt::Compound>,
    /// Whether a Plank build saved this world before (`"Plank"` in `level.dat`'s
    /// `ServerBrands`; the official-compatible brand list Plank appends to on every save).
    /// A world written only by the official server or Paper never carries it.
    pub written_by_plank: bool,
    /// Whether the one-time repair of saved POI tickets no living villager remembers
    /// (a record Plank writes in `level.dat`, under a key the official server does not
    /// read) already ran for this world.
    pub poi_ticket_repair_done: bool,
}

/// A `portal` chunk ticket as a level's `chunk_tickets` saved data keeps it (M12 Q3): vanilla
/// persists that ticket type (`TicketType.PORTAL` has `FLAG_PERSIST`) with its ticks left, and
/// a restart activates it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredPortalTicket {
    /// The ticket's centre.
    pub chunk: ChunkPos,
    /// `ticks_left`.
    pub ticks_left: i64,
}

impl WorldInfo {
    /// A world that exists only in memory, for servers running without persistent storage
    /// (`NullStorage`): classic superflat, spawn and game time as given, default clocks.
    ///
    /// `created` is `false`: nothing exists on disk, so there is nothing to pregenerate into.
    pub fn transient(
        name: &str,
        seed: i64,
        spawn: SpawnPoint,
        difficulty: Difficulty,
        hardcore: bool,
    ) -> Self {
        Self {
            level_name: name.to_owned(),
            created: false,
            seed,
            dimensions: vec![(
                LevelId::OVERWORLD,
                StoredGenerator::Flat(FlatSettings::classic()),
            )],
            levels: Vec::new(),
            spawn,
            game_time: 0,
            clocks: default_clocks(),
            game_rules: Vec::new(),
            weather: WeatherSnapshot::default(),
            difficulty,
            difficulty_locked: false,
            hardcore,
            world_uuid: None,
            border: BorderSettings::DEFAULT,
            portal_tickets: Vec::new(),
            forced_chunks: Vec::new(),
            raids: None,
            wandering_trader: None,
            scoreboard: None,
            command_storage: Vec::new(),
            maps: Vec::new(),
            last_map_id: -1,
            custom_boss_events: None,
            stopwatches: None,
            random_sequences: None,
            written_by_plank: false,
            poi_ticket_repair_done: false,
            initialized: true,
        }
    }
}

impl WorldInfo {
    /// The stored overworld generator.
    ///
    /// Storage always lists the overworld; should a hand-built value lack it, this is an
    /// empty [`StoredGenerator::Other`], which runs no generator.
    pub fn generator(&self) -> &StoredGenerator {
        static MISSING: StoredGenerator = StoredGenerator::Other {
            kind: String::new(),
        };
        self.generator_of(LevelId::OVERWORLD).unwrap_or(&MISSING)
    }

    /// The stored generator of `level`, `None` when the world has no such level stem.
    pub fn generator_of(&self, level: LevelId) -> Option<&StoredGenerator> {
        self.dimensions
            .iter()
            .find(|(id, _)| *id == level)
            .map(|(_, generator)| generator)
    }

    /// The Paper world UUID of `level`: [`Self::world_uuid`] for the overworld, the level's
    /// own UUID otherwise. Players saved in a level are stamped with its UUID.
    pub fn world_uuid_of(&self, level: LevelId) -> Option<Uuid> {
        if level == LevelId::OVERWORLD {
            self.world_uuid
        } else {
            self.levels
                .iter()
                .find(|data| data.level == level)
                .map(|data| data.world_uuid)
        }
    }

    /// The world border of `level`: [`Self::border`] for the overworld, the level's own
    /// otherwise, and vanilla's defaults for a level the world does not list.
    pub fn border_of(&self, level: LevelId) -> BorderSettings {
        if level == LevelId::OVERWORLD {
            self.border
        } else {
            self.levels
                .iter()
                .find(|data| data.level == level)
                .map_or(BorderSettings::DEFAULT, |data| data.border)
        }
    }

    /// The stored weather of `level`: [`Self::weather`] for the overworld, the level's own
    /// otherwise, and the overworld's for a level the world does not list.
    pub fn weather_of(&self, level: LevelId) -> WeatherSnapshot {
        if level == LevelId::OVERWORLD {
            self.weather
        } else {
            self.levels
                .iter()
                .find(|data| data.level == level)
                .map_or(self.weather, |data| data.weather)
        }
    }

    /// The stored world clocks of `level`: [`Self::clocks`] for the overworld, the level's
    /// own otherwise, and the overworld's for a level the world does not list.
    pub fn clocks_of(&self, level: LevelId) -> &[ClockSnapshot] {
        if level == LevelId::OVERWORLD {
            &self.clocks
        } else {
            self.levels
                .iter()
                .find(|data| data.level == level)
                .map_or(&self.clocks, |data| &data.clocks)
        }
    }

    /// The game time of `level`: [`Self::game_time`] for the overworld, the level's own
    /// otherwise, and the overworld's for a level the world does not list.
    pub fn game_time_of(&self, level: LevelId) -> i64 {
        if level == LevelId::OVERWORLD {
            self.game_time
        } else {
            self.levels
                .iter()
                .find(|data| data.level == level)
                .map_or(self.game_time, |data| data.game_time)
        }
    }

    /// The stored value of the game rule `name` (registry path, e.g. `advance_time`).
    pub fn game_rule(&self, name: &str) -> Option<GameRuleSetting> {
        self.game_rules
            .iter()
            .find(|(stored, _)| stored == name)
            .map(|(_, value)| *value)
    }

    /// The `advance_time` game rule: whether clocks advance (default on).
    pub fn advance_time(&self) -> bool {
        !matches!(
            self.game_rule("advance_time"),
            Some(GameRuleSetting::Bool(false))
        )
    }
}

/// A stored game rule value (vanilla stores booleans as bytes and integers as ints).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GameRuleSetting {
    /// A boolean rule's value.
    Bool(bool),
    /// An integer rule's value.
    Int(i32),
}

/// The `minecraft:weather` saved data (vanilla `WeatherData`): the cycle timers and flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WeatherSnapshot {
    /// Ticks of forced clear weather left (`/weather clear`).
    pub clear_weather_time: i32,
    /// Ticks until the raining flag flips.
    pub rain_time: i32,
    /// Ticks until the thundering flag flips.
    pub thunder_time: i32,
    /// Whether it is raining.
    pub raining: bool,
    /// Whether it is thundering.
    pub thundering: bool,
}

/// The difficulty values the application owns (hardcore is fixed at world creation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DifficultySetting {
    /// The world difficulty.
    pub difficulty: Difficulty,
    /// Whether the difficulty is locked.
    pub locked: bool,
}

/// One clock per `minecraft:world_clock` registry entry, in registry order, with vanilla's
/// `ClockState` defaults.
fn default_clocks() -> Vec<ClockSnapshot> {
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::registry::synced_registry("minecraft:world_clock").map_or_else(Vec::new, |r| {
        (0..r.len())
            .filter_map(|i| u32::try_from(i).ok().and_then(|i| r.entry(i)))
            .map(ClockSnapshot::new)
            .collect()
    })
}

/// The world spawn: a block position, the facing new players get and the level it is in
/// (vanilla's `RespawnData` holds a global position; `/setworldspawn` stores the level it ran
/// in).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SpawnPoint {
    /// The level the spawn is in (the overworld by default).
    pub level: LevelId,
    /// The spawn block.
    pub pos: BlockPos,
    /// Yaw in degrees.
    pub yaw: f32,
    /// Pitch in degrees.
    pub pitch: f32,
}

/// The state of one world clock (vanilla `ClockState`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClockSnapshot {
    /// The clock's identifier, e.g. `minecraft:overworld`.
    pub id: String,
    /// Whole ticks elapsed.
    pub total_ticks: i64,
    /// The fraction of a tick accumulated by a rate other than 1.
    pub partial_tick: f32,
    /// Ticks the clock advances per game tick.
    pub rate: f32,
    /// Whether the clock is paused.
    pub paused: bool,
}

impl ClockSnapshot {
    /// A clock at zero with vanilla's defaults: `partial_tick` 0, `rate` 1, not paused.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            total_ticks: 0,
            partial_tick: 0.0,
            rate: 1.0,
            paused: false,
        }
    }
}

/// The saved data a level other than the overworld keeps in its own `data/` folder (Paper's
/// layout: each level is a world of its own).
#[derive(Debug, Clone, PartialEq)]
pub struct LevelData {
    /// The level.
    pub level: LevelId,
    /// The level's world UUID (Paper's `paper/metadata`). A level that has none yet gets a
    /// new random UUID at open, written with the level's first save.
    pub world_uuid: Uuid,
    /// The stored `ender_dragon_fight` of the end (`None` for every other level, and for an
    /// end that has none, or whose file was refused or cannot be read: the fight then starts
    /// from vanilla's defaults and the file is never written).
    pub end_fight: Option<EndFightState>,
    /// The level's stored `portal` chunk tickets (M12 Q3).
    pub portal_tickets: Vec<StoredPortalTicket>,
    /// The level's stored `forced` chunk tickets (`/forceload`).
    pub forced_chunks: Vec<ChunkPos>,
    /// The level's stored `minecraft:raids` data compound (M11e), as for
    /// [`WorldInfo::raids`].
    pub raids: Option<plank_nbt::Compound>,
    /// The level's world border (its `world_border` saved data).
    pub border: BorderSettings,
    /// The level's stored weather (its own `weather` saved data, as Paper keeps one
    /// `WeatherData` per level).
    pub weather: WeatherSnapshot,
    /// The level's stored world clocks (its own `world_clocks` saved data, as Paper keeps
    /// one clock manager per level by default).
    pub clocks: Vec<ClockSnapshot>,
    /// The level's game time (its `paper/level_overrides` `game_time`: Paper ticks every
    /// level's own counter).
    pub game_time: i64,
    /// The level's own difficulty (Paper's per-level difficulty, from the level's
    /// `difficulty_settings` overrides; the overworld's when the level has none).
    pub difficulty: Difficulty,
    /// Whether the level's difficulty is locked.
    pub difficulty_locked: bool,
}

/// A level's `world_border` saved data (vanilla `WorldBorder.Settings`): every level has its
/// own border. A level without the file, or whose file is refused or cannot be read, has
/// [`BorderSettings::DEFAULT`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderSettings {
    /// `center_x`.
    pub center_x: f64,
    /// `center_z`.
    pub center_z: f64,
    /// `damage_per_block`.
    pub damage_per_block: f64,
    /// `safe_zone`.
    pub safe_zone: f64,
    /// `warning_blocks`.
    pub warning_blocks: i32,
    /// `warning_time`, in seconds.
    pub warning_time: i32,
    /// `size`: the diameter (the size a moving border starts from).
    pub size: f64,
    /// `lerp_time`: the ticks a moving border has left (0 for a still one).
    pub lerp_time: i64,
    /// `lerp_target`: the size a moving border reaches.
    pub lerp_target: f64,
}

impl BorderSettings {
    /// Vanilla's `WorldBorder.Settings.DEFAULT`: centred on the origin, the largest size
    /// (`5.999997E7F`), 5 warning blocks and a 300 second warning time.
    pub const DEFAULT: Self = Self {
        center_x: 0.0,
        center_z: 0.0,
        damage_per_block: 0.2,
        safe_zone: 5.0,
        warning_blocks: 5,
        warning_time: 300,
        size: 59_999_968.0,
        lerp_time: 0,
        lerp_target: 0.0,
    };
}

impl Default for BorderSettings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The `ender_dragon_fight` saved data Plank owns: vanilla's `EnderDragonFight` codec. Every
/// key it stores is read and written back, so a world saved by Paper loads and a world Plank
/// saves keeps Paper's meaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndFightState {
    /// `needs_state_scanning`: the first scan of the arena is still to run.
    pub needs_state_scanning: bool,
    /// `dragon_killed`.
    pub dragon_killed: bool,
    /// `previously_killed`: the dragon was killed before, so the egg no longer spawns.
    pub previously_killed: bool,
    /// `respawn_stage`: the crystal respawn ritual's stage, when one is running.
    pub respawn_stage: Option<DragonRespawnStage>,
    /// `respawn_time`: ticks the current respawn stage has run.
    pub respawn_time: i32,
    /// `dragon_uuid`: the dragon the fight owns, once one exists.
    pub dragon_uuid: Option<Uuid>,
    /// `exit_portal_location`: the centre of the exit portal, once known.
    pub exit_portal_location: Option<BlockPos>,
    /// `gateways`: the indices (0 to 19) of the end gateways still to spawn, in the order
    /// they are taken from the end of the list.
    pub gateways: Vec<i32>,
    /// `respawn_crystals`: the crystals placed by the players for the respawn ritual.
    pub respawn_crystals: Vec<Uuid>,
}

/// `DragonRespawnStage`: the five stages of the crystal respawn ritual, stored by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DragonRespawnStage {
    /// `start`: the crystals point at the island's centre.
    #[default]
    Start,
    /// `preparing_to_summon_pillars`: the 100-tick warning.
    PreparingToSummonPillars,
    /// `summoning_pillars`: one spike regenerated every 40 ticks.
    SummoningPillars,
    /// `summoning_dragon`: the last 100 ticks.
    SummoningDragon,
    /// `end`: the dragon was made.
    End,
}

impl DragonRespawnStage {
    /// The saved name (`getSerializedName`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::PreparingToSummonPillars => "preparing_to_summon_pillars",
            Self::SummoningPillars => "summoning_pillars",
            Self::SummoningDragon => "summoning_dragon",
            Self::End => "end",
        }
    }

    /// The stage stored as `name`; `None` for an unknown name (vanilla's codec refuses it).
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::Start,
            Self::PreparingToSummonPillars,
            Self::SummoningPillars,
            Self::SummoningDragon,
            Self::End,
        ]
        .into_iter()
        .find(|stage| stage.name() == name)
    }
}

impl EndFightState {
    /// Vanilla's `EnderDragonFight.createDefault` before its `init` fills the gateways: a
    /// scan is needed and nothing has happened yet.
    pub fn new() -> Self {
        Self {
            needs_state_scanning: true,
            dragon_killed: false,
            previously_killed: false,
            respawn_stage: None,
            respawn_time: 0,
            dragon_uuid: None,
            exit_portal_location: None,
            gateways: Vec::new(),
            respawn_crystals: Vec::new(),
        }
    }

    /// Whether a respawn ritual is running (`respawn_stage` present).
    pub const fn is_respawning(&self) -> bool {
        self.respawn_stage.is_some()
    }
}

impl Default for EndFightState {
    fn default() -> Self {
        Self::new()
    }
}

/// A level stem's generator as stored in `world_gen_settings` (R53).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredGenerator {
    /// `minecraft:flat` with its settings.
    Flat(FlatSettings),
    /// `minecraft:noise`, with its settings id; `None` when the settings are an inline
    /// compound (the codec accepts an id or an object).
    Noise {
        /// The noise settings id, e.g. `minecraft:overworld`.
        settings: Option<String>,
        /// The biome source.
        biome_source: StoredBiomeSource,
        /// `world_gen_settings.generate_structures` (vanilla's default is true).
        generate_structures: bool,
    },
    /// `minecraft:debug`, the debug world's block-state grid (it has no settings).
    Debug,
    /// Any other generator type, or a malformed generator compound.
    Other {
        /// The stored generator `type`, or a description of what was malformed.
        kind: String,
    },
}

/// A noise generator's stored biome source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredBiomeSource {
    /// `minecraft:multi_noise` with its parameter list preset, e.g. `minecraft:overworld`;
    /// `None` when the biomes are listed inline (the codec accepts a preset or a list).
    MultiNoise {
        /// The preset id.
        preset: Option<String>,
    },
    /// `minecraft:fixed`: one biome everywhere.
    Fixed {
        /// The biome id, e.g. `minecraft:plains`.
        biome: String,
    },
    /// `minecraft:the_end`: the end's biomes by distance and erosion.
    TheEnd,
    /// Any other biome source type (such as `minecraft:checkerboard`), or a biome source that
    /// does not decode.
    Other {
        /// The stored type, or a description of what was malformed.
        kind: String,
    },
}

/// Stored superflat settings (`FlatLevelGeneratorSettings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatSettings {
    /// Layers from the bottom of the world up.
    pub layers: Vec<FlatLayerSpec>,
    /// The biome of every generated chunk, e.g. `minecraft:plains`.
    pub biome: String,
    /// Whether biome features are enabled.
    pub features: bool,
    /// Whether lakes are enabled.
    pub lakes: bool,
    /// The structure sets used; `None` (missing or unparseable) means all of them.
    pub structure_overrides: Option<Vec<String>>,
    /// `world_gen_settings.generate_structures`.
    pub generate_structures: bool,
}

impl FlatSettings {
    /// The classic superflat preset exactly as Paper writes it for a new world (R55): bedrock,
    /// two dirt and grass, plains, no features or lakes, strongholds and villages as structure
    /// overrides, and structure generation off (Plank never stores settings it cannot
    /// reproduce).
    pub fn classic() -> Self {
        Self {
            layers: vec![
                FlatLayerSpec::new("minecraft:bedrock", 1),
                FlatLayerSpec::new("minecraft:dirt", 2),
                FlatLayerSpec::new("minecraft:grass_block", 1),
            ],
            biome: "minecraft:plains".to_owned(),
            features: false,
            lakes: false,
            structure_overrides: Some(vec![
                "minecraft:strongholds".to_owned(),
                "minecraft:villages".to_owned(),
            ]),
            generate_structures: false,
        }
    }
}

/// One superflat layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatLayerSpec {
    /// The block id; the layer uses its default state.
    pub block: String,
    /// The layer thickness in blocks.
    pub height: u32,
}

impl FlatLayerSpec {
    /// A layer of `height` blocks of `block`.
    pub fn new(block: impl Into<String>, height: u32) -> Self {
        Self {
            block: block.into(),
            height,
        }
    }
}

/// The level values the application owns, saved by [`crate::WorldStorage::save_level`].
///
/// Storage merges them into the documents it read, preserving everything else (R54).
///
/// A save of the overworld writes the world's documents (`level.dat`, the clocks, the game
/// rules, the weather and the overworld's Paper data). A save of another level writes only
/// that level's own data (`paper/level_overrides`, with `game_time`, the difficulty and the
/// spawn, `paper/metadata` the first time, its `weather` and its `world_clocks`): vanilla
/// shares the clocks, the rules and the weather between levels, so the rules are ignored
/// there, but Paper keeps the weather and the clocks per level, so `weather` and `clocks`
/// are honoured for every level.
#[derive(Debug, Clone, PartialEq)]
pub struct LevelSave {
    /// The level saved ([`LevelId::OVERWORLD`] for the world's documents).
    pub level: LevelId,
    /// The game time in ticks.
    pub game_time: i64,
    /// The world clocks.
    pub clocks: Vec<ClockSnapshot>,
    /// The server's default game mode, written as `level.dat`'s `GameType`.
    pub default_game_mode: GameMode,
    /// Every available game rule with its value, keyed by registry path; `None` leaves the
    /// stored rules untouched. Stored rules missing from the list are kept.
    pub game_rules: Option<Vec<(String, GameRuleSetting)>>,
    /// The weather; `None` leaves the stored weather untouched.
    pub weather: Option<WeatherSnapshot>,
    /// The difficulty and its lock; `None` leaves the stored settings untouched.
    pub difficulty: Option<DifficultySetting>,
    /// The world spawn; `None` leaves the stored spawn untouched.
    pub spawn: Option<SpawnPoint>,
    /// The end's `ender_dragon_fight` (only a save of the end writes it); `None` leaves the
    /// stored data untouched.
    pub end_fight: Option<EndFightState>,
    /// The level's `portal` chunk tickets (M12 Q3), replacing the stored ones; `None` leaves
    /// the stored data untouched.
    pub portal_tickets: Option<Vec<StoredPortalTicket>>,
    /// The level's `forced` chunk tickets, replacing the stored ones; `None` leaves the
    /// stored data untouched.
    pub forced_chunks: Option<Vec<ChunkPos>>,
    /// The level's world border, written when it changed; `None` leaves the stored data
    /// untouched.
    pub border: Option<BorderSettings>,
    /// The level's `minecraft:raids` data compound (M11e), written when it changed; `None`
    /// leaves the stored data untouched.
    pub raids: Option<Box<plank_nbt::Compound>>,
    /// The root `minecraft:scoreboard` data compound, written when it changed; `None` leaves
    /// the stored data untouched.
    pub scoreboard: Option<Box<plank_nbt::Compound>>,
    /// Command storage documents to write, as `namespace -> contents`; `None` leaves the
    /// stored data untouched.
    pub command_storage: Option<Vec<(String, plank_nbt::Compound)>>,
    /// The `custom_boss_events` saved-data `data` compound, written when present (and the
    /// legacy `level.dat` copy removed); `None` leaves the stored data untouched.
    pub custom_boss_events: Option<Box<plank_nbt::Compound>>,
    /// The root `minecraft:stopwatches` saved-data `data` compound, written when it changed
    /// (only a save of the overworld writes it); `None` leaves the stored data untouched.
    pub stopwatches: Option<Box<plank_nbt::Compound>>,
    /// The root `minecraft:random_sequences` saved-data `data` compound, written when it
    /// changed (only a save of the overworld writes it); `None` leaves the stored data
    /// untouched.
    pub random_sequences: Option<Box<plank_nbt::Compound>>,
    /// The overworld's `minecraft:wandering_trader` data compound, written when it changed
    /// (only a save of the overworld writes it); `None` leaves the stored data untouched.
    pub wandering_trader: Option<Box<plank_nbt::Compound>>,
    /// Whether the one-time repair of saved POI tickets ran in this session: `Some(true)`
    /// records it in `level.dat` (under a key the official server does not read) so the
    /// repair never runs twice on one world; `None` leaves the record untouched.
    pub poi_ticket_repair_done: Option<bool>,
    /// The overworld's `initialized` flag (`level.dat` and `paper/level_overrides`):
    /// `Some(true)` only in the save that stores the spawn search's result; `None` leaves
    /// the stored flag untouched.
    pub initialized: Option<bool>,
}

/// Maps to save: the server-wide map documents that changed (`maps/<id>` saved-data files,
/// one store for every level), and the map id counter. They are not part of [`LevelSave`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MapsSave {
    /// Changed maps: the map id and its saved-data `data` compound.
    pub maps: Vec<(i32, plank_nbt::Compound)>,
    /// The last map id, when the counter changed.
    pub last_map_id: Option<i32>,
}

impl LevelSave {
    /// A save of the overworld's game time, the clocks and the default game mode only: every
    /// other value stays as stored.
    pub fn new(game_time: i64, clocks: Vec<ClockSnapshot>, default_game_mode: GameMode) -> Self {
        Self {
            level: LevelId::OVERWORLD,
            game_time,
            clocks,
            default_game_mode,
            game_rules: None,
            weather: None,
            difficulty: None,
            spawn: None,
            end_fight: None,
            portal_tickets: None,
            forced_chunks: None,
            border: None,
            raids: None,
            scoreboard: None,
            command_storage: None,
            custom_boss_events: None,
            stopwatches: None,
            random_sequences: None,
            wandering_trader: None,
            poi_ticket_repair_done: None,
            initialized: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_flat_settings_match_papers_new_world() {
        let classic = FlatSettings::classic();
        let layers: Vec<(&str, u32)> = classic
            .layers
            .iter()
            .map(|l| (l.block.as_str(), l.height))
            .collect();
        assert_eq!(
            layers,
            [
                ("minecraft:bedrock", 1),
                ("minecraft:dirt", 2),
                ("minecraft:grass_block", 1)
            ]
        );
        assert_eq!(classic.biome, "minecraft:plains");
        assert!(!classic.features);
        assert!(!classic.lakes);
        assert!(!classic.generate_structures);
        assert_eq!(
            classic.structure_overrides.as_deref(),
            Some(
                &[
                    "minecraft:strongholds".to_owned(),
                    "minecraft:villages".to_owned()
                ][..]
            )
        );
    }

    #[test]
    fn advance_time_reads_the_stored_rule() {
        let mut info = WorldInfo::transient("w", 0, SpawnPoint::default(), Difficulty::Easy, false);
        assert!(info.advance_time());
        info.game_rules
            .push(("advance_time".to_owned(), GameRuleSetting::Bool(false)));
        assert!(!info.advance_time());
        assert_eq!(
            info.game_rule("advance_time"),
            Some(GameRuleSetting::Bool(false))
        );
        assert_eq!(info.game_rule("pvp"), None);
    }

    #[test]
    #[allow(clippy::float_cmp)] // exact defaults
    fn transient_world_is_classic_flat_with_default_clocks() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let spawn = SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        };
        let info = WorldInfo::transient("world", 42, spawn, Difficulty::Hard, true);
        assert_eq!(info.level_name, "world");
        assert!(!info.created);
        assert_eq!(info.seed, 42);
        assert_eq!(
            info.generator(),
            &StoredGenerator::Flat(FlatSettings::classic())
        );
        assert_eq!(info.generator_of(LevelId::NETHER), None);
        assert!(info.levels.is_empty());
        assert_eq!(info.spawn, spawn);
        assert_eq!(info.game_time, 0);
        assert!(info.advance_time());
        assert!(info.game_rules.is_empty());
        assert_eq!(info.weather, WeatherSnapshot::default());
        assert_eq!(info.difficulty, Difficulty::Hard);
        assert!(!info.difficulty_locked);
        assert!(info.hardcore);
        assert_eq!(info.world_uuid, None);
        let ids: Vec<&str> = info.clocks.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["minecraft:overworld", "minecraft:the_end"]);
        assert!(
            info.clocks
                .iter()
                .all(|c| c.total_ticks == 0 && c.partial_tick == 0.0 && c.rate == 1.0 && !c.paused)
        );
    }

    #[test]
    fn per_level_lookups() {
        let mut info = WorldInfo::transient("w", 0, SpawnPoint::default(), Difficulty::Easy, false);
        info.world_uuid = Some(Uuid::from_u128(1));
        info.dimensions.push((LevelId::END, StoredGenerator::Debug));
        info.levels.push(LevelData {
            portal_tickets: Vec::new(),
            forced_chunks: Vec::new(),
            raids: None,
            level: LevelId::END,
            world_uuid: Uuid::from_u128(3),
            end_fight: None,
            border: BorderSettings {
                warning_time: 15,
                ..BorderSettings::DEFAULT
            },
            weather: WeatherSnapshot {
                rain_time: 9,
                ..WeatherSnapshot::default()
            },
            clocks: vec![ClockSnapshot {
                total_ticks: 42,
                ..ClockSnapshot::new("minecraft:overworld")
            }],
            game_time: 1234,
            difficulty: Difficulty::Hard,
            difficulty_locked: true,
        });
        assert_eq!(
            info.generator_of(LevelId::END),
            Some(&StoredGenerator::Debug)
        );
        assert_eq!(
            info.world_uuid_of(LevelId::OVERWORLD),
            Some(Uuid::from_u128(1))
        );
        assert_eq!(info.world_uuid_of(LevelId::END), Some(Uuid::from_u128(3)));
        assert_eq!(info.world_uuid_of(LevelId::NETHER), None);
        assert_eq!(info.border_of(LevelId::OVERWORLD), BorderSettings::DEFAULT);
        assert_eq!(info.border_of(LevelId::END).warning_time, 15);
        assert_eq!(info.border_of(LevelId::NETHER).warning_time, 300);
        assert_eq!(info.weather_of(LevelId::END).rain_time, 9);
        assert_eq!(info.game_time_of(LevelId::END), 1234);
        assert_eq!(info.game_time_of(LevelId::NETHER), info.game_time);
        assert_eq!(info.clocks_of(LevelId::END)[0].total_ticks, 42);
        assert_eq!(info.clocks_of(LevelId::NETHER), info.clocks.as_slice());
        assert_eq!(
            info.weather_of(LevelId::NETHER),
            info.weather,
            "an unlisted level keeps the overworld weather"
        );
        info.dimensions.clear();
        assert_eq!(
            info.generator(),
            &StoredGenerator::Other {
                kind: String::new()
            }
        );
    }
}
