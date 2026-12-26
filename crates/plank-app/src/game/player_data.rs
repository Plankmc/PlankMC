//! Placing a joining player from their stored data: vanilla's sanitising of positions,
//! rotations, game modes and abilities, and the rolling player save schedule.
//!
//! Storage hands the application raw stored values ([`StoredPlayer`]); this module applies
//! the rules vanilla applies while loading and placing a player (R61-R63): it decides where
//! the player appears, which values are kept, and whether the join must be refused. Keeping
//! these rules here, not in the adapter, means every storage backend places players the same
//! way.
//!
//! Sources: V `Entity.java:2203-2233` (load), `Entity.java:4030-4048` (rotation setters),
//! `Inventory.java:73-79` (selected slot), `GameType.java:26,68-90,101` (mode lookup and
//! abilities), Paper's `PrepareSpawnTask` patch (world selection).

use std::collections::BTreeSet;
use std::sync::Arc;

use plank_game::inventory::persist::{LoadedItems, decode_items};
use plank_nbt::Compound;
use plank_ports::{
    ConnectionId, LevelId, PlayerLoadResult, SideFiles, SpawnPoint, StoredAbilities, StoredPlayer,
};
use plank_types::log_text;
use plank_types::{GameMode, Vec3};
use rustc_hash::FxHashMap;
use tracing::warn;
use uuid::Uuid;

/// Vanilla's horizontal position bound (`Entity.load`).
const MAX_HORIZONTAL: f64 = 3.000_051_2E7;
/// Vanilla's vertical position bound (`Entity.load`).
const MAX_VERTICAL: f64 = 2.0E7;
/// Velocity components above this are dropped on load (`Entity.load`).
const MAX_MOTION: f64 = 10.0;
#[cfg(test)]
const OVERWORLD: &str = "minecraft:overworld";

/// What the join path knows about the world when it places a player.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SpawnContext {
    /// The world spawn (`level` is the level it was set in).
    pub spawn: SpawnPoint,
    /// The loaded levels with their world UUIDs, if known (R63; M12), in vanilla's order.
    pub levels: Vec<(LevelId, Option<Uuid>)>,
    /// The server's default game mode, for players without a stored one.
    pub default_mode: GameMode,
    /// `force-gamemode`: the mode every joining player is forced into (the current
    /// default), overriding a stored one; `None` without the setting.
    pub forced_mode: Option<GameMode>,
    /// The player's name (log text).
    pub name: String,
}

impl SpawnContext {
    /// `MinecraftServer.findRespawnDimension`: the spawn's level when it is loaded, else the
    /// overworld.
    fn spawn_level(&self) -> LevelId {
        let level = self.spawn.level;
        if self.levels.iter().any(|(known, _)| *known == level) {
            level
        } else {
            LevelId::OVERWORLD
        }
    }
}

/// Why a join was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SpawnRejection {
    /// The stored data cannot be placed (vanilla logs `Couldn't place player in world` and
    /// kicks with `multiplayer.disconnect.invalid_player_data`). The string is the detail.
    InvalidPlayerData(String),
    /// The player file could not be read because of an I/O error; kick with R61's literal
    /// text and write nothing. The string is the storage error.
    DataUnavailable(String),
}

/// Whether the player's data may be written back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlayerPersistence {
    /// Saved on quit, on shutdown and by the rolling autosave.
    Normal,
    /// The stored file was refused (R61): it is never written this session.
    ReadOnly,
}

/// Where and how a joining player appears, after sanitising.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent stored values
pub(crate) struct PlayerSpawn {
    /// The level the player appears in (M12).
    pub level: LevelId,
    /// Feet position.
    pub pos: Vec3,
    /// Yaw in degrees (raw, not wrapped).
    pub yaw: f32,
    /// Pitch in degrees, within -90..=90.
    pub pitch: f32,
    /// Velocity after vanilla's load filter (components above 10 dropped).
    pub motion: [f64; 3],
    /// Whether the player stands on the ground.
    pub on_ground: bool,
    /// The game mode.
    pub game_mode: GameMode,
    /// The previous game mode, `None` when not stored.
    pub previous_game_mode: Option<GameMode>,
    /// The abilities after the game mode's rules were applied.
    pub abilities: StoredAbilities,
    /// The selected hotbar slot, 0..=8.
    pub selected_slot: u8,
    /// Where the player last died: dimension and block position.
    pub last_death: Option<(String, [i32; 3])>,
    /// Ticks before the player can use a portal again.
    pub portal_cooldown: i32,
    /// Whether the player was dead in the file: they join dead at their saved position and
    /// the death screen's respawn runs the usual respawn.
    pub saved_dead: bool,
    /// Whether the data may be saved back.
    pub persistence: PlayerPersistence,
    /// The stored document, handed back on save so unowned keys survive (R64).
    pub raw: Option<Arc<Compound>>,
    /// When the player logged in, in milliseconds since the Unix epoch.
    pub login_ms: i64,
    /// The decoded inventory, equipment and ender chest (M7 D19).
    pub items: LoadedItems,
    /// No position was stored: vanilla's `PrepareSpawnTask` searches the player's first
    /// position around the world spawn (`PlayerSpawnFinder.findSpawn`).
    pub search_spawn: bool,
    /// The ticks since rest the player starts with (M11c1 PH: Paper's statistics file).
    pub time_since_rest: i32,
    /// The raw statistics file (`players/stats/<uuid>.json`), when it exists.
    pub stats_json: Option<String>,
    /// The raw advancements file (`players/advancements/<uuid>.json`), when it exists.
    pub advancements_json: Option<String>,
}

/// Places a joining player from the result of loading their data (R61-R63).
///
/// | Result | Outcome |
/// |---|---|
/// | `NotFound`, `Corrupt` | world spawn, default mode, `Normal` |
/// | `Refused` | world spawn, default mode, `ReadOnly` (storage already logged why) |
/// | `Unavailable` | `Err(DataUnavailable)` |
/// | `Loaded` | sanitised stored values; a player saved dead joins dead at the saved place |
pub(crate) fn resolve_spawn(
    result: PlayerLoadResult,
    at_ms: i64,
    ctx: &SpawnContext,
) -> Result<PlayerSpawn, SpawnRejection> {
    match result {
        PlayerLoadResult::NotFound { side_files }
        | PlayerLoadResult::Corrupt { side_files, .. } => {
            Ok(fresh(ctx, at_ms, PlayerPersistence::Normal, &side_files))
        }
        PlayerLoadResult::Refused { side_files, .. } => {
            Ok(fresh(ctx, at_ms, PlayerPersistence::ReadOnly, &side_files))
        }
        PlayerLoadResult::Unavailable { error } => Err(SpawnRejection::DataUnavailable(error)),
        PlayerLoadResult::Loaded(data) => {
            let raw = Arc::clone(&data.raw);
            loaded(&data.stored, raw, at_ms, ctx)
        }
    }
}

/// A player without usable data: the spawn, the default mode and vanilla's default abilities.
/// The statistics and advancements files still load on their own (vanilla's
/// `PlayerList.getPlayerStats` / `getPlayerAdvancements`), so they travel with the fresh
/// player instead of being wiped at the next save.
fn fresh(
    ctx: &SpawnContext,
    at_ms: i64,
    persistence: PlayerPersistence,
    side_files: &SideFiles,
) -> PlayerSpawn {
    let (yaw, pitch) = sanitize_rotation(None, &ctx.spawn);
    PlayerSpawn {
        level: ctx.spawn_level(),
        pos: spawn_centre(&ctx.spawn),
        yaw,
        pitch,
        motion: [0.0; 3],
        on_ground: false,
        game_mode: ctx.forced_mode.unwrap_or(ctx.default_mode),
        previous_game_mode: None,
        abilities: abilities_for(
            ctx.forced_mode.unwrap_or(ctx.default_mode),
            StoredAbilities::default(),
        ),
        selected_slot: 0,
        last_death: None,
        portal_cooldown: 0,
        saved_dead: false,
        persistence,
        raw: None,
        login_ms: at_ms,
        items: LoadedItems::default(),
        search_spawn: true,
        time_since_rest: side_files.time_since_rest.unwrap_or(0),
        stats_json: side_files.stats_json.clone(),
        advancements_json: side_files.advancements_json.clone(),
    }
}

fn loaded(
    stored: &StoredPlayer,
    raw: Arc<Compound>,
    at_ms: i64,
    ctx: &SpawnContext,
) -> Result<PlayerSpawn, SpawnRejection> {
    // Everything that makes vanilla throw is checked before anything else is decided.
    let pos = sanitize_pos(stored.pos, &ctx.spawn).map_err(SpawnRejection::InvalidPlayerData)?;
    let selected_slot = u8::try_from(stored.selected_slot)
        .ok()
        .filter(|slot| *slot <= 8)
        .ok_or_else(|| {
            SpawnRejection::InvalidPlayerData(format!(
                "Invalid selected slot {}",
                stored.selected_slot
            ))
        })?;
    // Without a stored position and without a stored level the player starts in the world
    // spawn's level, like one without a file; a saved position keeps its own rule.
    let level = if stored.pos.is_none()
        && stored.world_uuid.is_none()
        && stored
            .dimension
            .as_deref()
            .and_then(LevelId::from_name)
            .is_none_or(|named| !ctx.levels.iter().any(|(level, _)| *level == named))
    {
        ctx.spawn_level()
    } else {
        select_level(stored, ctx)
    };

    // `calculateGameModeForNewPlayer`: a forced mode (on this dedicated server)
    // wins over the stored one; the previous mode is kept as stored.
    let game_mode = ctx
        .forced_mode
        .unwrap_or_else(|| stored.game_type.map_or(ctx.default_mode, game_type_by_id));
    let previous_game_mode = stored.previous_game_type.map(game_type_by_id);
    let mut spawn = PlayerSpawn {
        level,
        pos,
        yaw: 0.0,
        pitch: 0.0,
        motion: sanitize_motion(stored.motion),
        on_ground: stored.on_ground,
        game_mode,
        previous_game_mode,
        abilities: abilities_for(game_mode, stored.abilities),
        selected_slot,
        last_death: stored.last_death_location.clone(),
        portal_cooldown: stored.portal_cooldown,
        saved_dead: false,
        persistence: PlayerPersistence::Normal,
        raw: Some(raw),
        login_ms: at_ms,
        items: load_items(stored, selected_slot, &ctx.name),
        search_spawn: stored.pos.is_none(),
        time_since_rest: stored.time_since_rest.unwrap_or(0),
        stats_json: stored.stats_json.clone(),
        advancements_json: stored.advancements_json.clone(),
    };
    (spawn.yaw, spawn.pitch) = sanitize_rotation(stored.rotation, &ctx.spawn);

    // A player saved dead joins dead: `PrepareSpawnTask` places the saved position and
    // level whatever the health, the stored health 0 reaches the client, and the respawn
    // click runs the usual respawn (respawn point, experience and inventory as on a death
    // in play). NaN counts as dead: vanilla's clamp keeps a NaN health, which would leave
    // the player in an undefined state.
    if stored
        .health
        .is_some_and(|health| health <= 0.0 || health.is_nan())
    {
        spawn.saved_dead = true;
    }
    Ok(spawn)
}

/// Decodes the stored items (D19). Entries that cannot be decoded stay locked in their slot
/// and are written back unchanged; they are reported once per load.
fn load_items(stored: &StoredPlayer, selected_slot: u8, name: &str) -> LoadedItems {
    let mut items = decode_items(
        &stored.inventory,
        &stored.ender_items,
        stored.equipment.as_ref(),
        selected_slot,
    );
    items.inventory.set_selected(selected_slot);
    if items.locked > 0 {
        warn!(
            "Player {}: kept {} item stack(s) that could not be read; they stay in their slots and cannot be moved",
            log_text(&name),
            items.locked
        );
    }
    items
}

/// R63 with Paper's level choice (`PrepareSpawnTask`; M12): a stored world UUID picks the
/// loaded level with that UUID, and a UUID no loaded level has means the overworld; without
/// a UUID, the stored `Dimension` picks its level when it is loaded, and the overworld
/// otherwise. The player keeps their stored position either way; the warnings explain a
/// player who does not land in the level they were saved in.
fn select_level(stored: &StoredPlayer, ctx: &SpawnContext) -> LevelId {
    if let Some(saved_in) = stored.world_uuid {
        if let Some((level, _)) = ctx.levels.iter().find(|(_, uuid)| *uuid == Some(saved_in)) {
            return *level;
        }
        let overworld_known = ctx
            .levels
            .iter()
            .any(|(level, uuid)| *level == LevelId::OVERWORLD && uuid.is_some());
        if overworld_known {
            warn!(
                "Player {} was saved in another world ({saved_in}); placing them in the overworld at their saved position",
                log_text(&ctx.name)
            );
        }
        return LevelId::OVERWORLD;
    }
    let Some(name) = stored.dimension.as_deref() else {
        return LevelId::OVERWORLD;
    };
    if let Some(level) =
        LevelId::from_name(name).filter(|level| ctx.levels.iter().any(|(l, _)| l == level))
    {
        return level;
    }
    warn!(
        "Unknown respawn dimension {}, defaulting to overworld",
        log_text(&name)
    );
    LevelId::OVERWORLD
}

/// The bottom centre of the spawn block, where players without a position appear.
fn spawn_centre(spawn: &SpawnPoint) -> Vec3 {
    Vec3::new(
        f64::from(spawn.pos.x) + 0.5,
        f64::from(spawn.pos.y),
        f64::from(spawn.pos.z) + 0.5,
    )
}

/// R62 `Pos`: absent means the spawn block's bottom centre; any NaN component refuses the
/// join (vanilla throws `Entity has invalid position`); infinities and huge values are
/// clamped to vanilla's bounds (x and z ±3.0000512E7, y ±2.0E7).
pub(crate) fn sanitize_pos(pos: Option<[f64; 3]>, spawn: &SpawnPoint) -> Result<Vec3, String> {
    let Some([x, y, z]) = pos else {
        return Ok(spawn_centre(spawn));
    };
    if x.is_nan() || y.is_nan() || z.is_nan() {
        return Err(format!("Entity has invalid position [{x}, {y}, {z}]"));
    }
    Ok(Vec3::new(
        x.clamp(-MAX_HORIZONTAL, MAX_HORIZONTAL),
        y.clamp(-MAX_VERTICAL, MAX_VERTICAL),
        z.clamp(-MAX_HORIZONTAL, MAX_HORIZONTAL),
    ))
}

/// R62 `Rotation`: absent means the spawn's angles. A finite yaw is kept raw (no wrapping:
/// the final `snapTo` does not wrap it); a finite pitch becomes `clamp(pitch % 360, -90, 90)`
/// (`Entity.setXRot`); a non-finite angle is discarded and stays at the entity default 0.
pub(crate) fn sanitize_rotation(rotation: Option<[f32; 2]>, spawn: &SpawnPoint) -> (f32, f32) {
    let Some([yaw, pitch]) = rotation else {
        return (spawn.yaw, spawn.pitch);
    };
    let yaw = if yaw.is_finite() { yaw } else { 0.0 };
    // Rust's `%` on floats is Java's: the result has the dividend's sign.
    let pitch = if pitch.is_finite() {
        (pitch % 360.0).clamp(-90.0, 90.0)
    } else {
        0.0
    };
    (yaw, pitch)
}

/// R62 `Motion`: a component whose magnitude exceeds 10 becomes 0; absent means at rest.
pub(crate) fn sanitize_motion(motion: Option<[f64; 3]>) -> [f64; 3] {
    motion.map_or([0.0; 3], |m| {
        m.map(|v| if v.abs() > MAX_MOTION { 0.0 } else { v })
    })
}

/// `GameType.byId` with the ZERO out-of-bounds strategy: an unknown id is Survival.
pub(crate) fn game_type_by_id(id: i32) -> GameMode {
    u8::try_from(id)
        .ok()
        .and_then(GameMode::from_id)
        .unwrap_or(GameMode::Survival)
}

/// The abilities a player has in `mode`, starting from the stored ones
/// (`GameType.updatePlayerAbilities`). Speeds are kept; `flying` survives only in creative
/// and is forced on in spectator.
pub(crate) fn abilities_for(mode: GameMode, stored: StoredAbilities) -> StoredAbilities {
    let mut abilities = stored;
    match mode {
        GameMode::Creative => {
            abilities.may_fly = true;
            abilities.instabuild = true;
            abilities.invulnerable = true;
        }
        GameMode::Spectator => {
            abilities.may_fly = true;
            abilities.instabuild = false;
            abilities.invulnerable = true;
            abilities.flying = true;
        }
        GameMode::Survival | GameMode::Adventure => {
            abilities.may_fly = false;
            abilities.instabuild = false;
            abilities.invulnerable = false;
            abilities.flying = false;
        }
    }
    abilities.may_build = !matches!(mode, GameMode::Adventure | GameMode::Spectator);
    abilities
}

/// The `PlayerAbilities` packet flags: 1 invulnerable, 2 flying, 4 may fly, 8 instant build.
pub(crate) fn abilities_flags(abilities: &StoredAbilities) -> u8 {
    u8::from(abilities.invulnerable)
        | u8::from(abilities.flying) << 1
        | u8::from(abilities.may_fly) << 2
        | u8::from(abilities.instabuild) << 3
}

/// The rolling player autosave (R66, Paper's incremental player saving): each player is due
/// `period` ticks after their join or last save, at most `max` per tick, oldest first, so a
/// full server's saves spread over many ticks instead of landing on one.
#[derive(Debug, Clone)]
pub(crate) struct PlayerSaveSchedule {
    period: u64,
    max: usize,
    /// Each tracked player's last save (or join) tick.
    last: FxHashMap<ConnectionId, u64>,
    /// The same entries ordered by `(tick, id)`: oldest first, ties by connection id.
    queue: BTreeSet<(u64, ConnectionId)>,
}

impl PlayerSaveSchedule {
    /// A schedule saving each player every `period` ticks, at most `max` per tick. A period
    /// of 0 disables the rolling saves (Paper skips them when the autosave period is 0);
    /// quit and shutdown saves are separate.
    pub fn new(period: u64, max: usize) -> Self {
        Self {
            period,
            max,
            last: FxHashMap::default(),
            queue: BTreeSet::new(),
        }
    }

    /// Starts tracking a player who joined at tick `now` (a rejoin restarts the timer).
    pub fn joined(&mut self, id: ConnectionId, now: u64) {
        self.left(id);
        self.last.insert(id, now);
        self.queue.insert((now, id));
    }

    /// Stops tracking a player.
    pub fn left(&mut self, id: ConnectionId) {
        if let Some(tick) = self.last.remove(&id) {
            self.queue.remove(&(tick, id));
        }
    }

    /// The players to save at tick `now`, oldest first, at most `max`; their timers restart
    /// at `now`, so the caller must save every returned player.
    pub fn due(&mut self, now: u64) -> Vec<ConnectionId> {
        let mut due = Vec::new();
        if self.period == 0 {
            return due;
        }
        while due.len() < self.max {
            let Some(&(tick, id)) = self.queue.first() else {
                break;
            };
            if now.saturating_sub(tick) < self.period {
                break;
            }
            self.queue.remove(&(tick, id));
            due.push(id);
        }
        for &id in &due {
            self.last.insert(id, now);
            self.queue.insert((now, id));
        }
        due
    }

    /// How many players are tracked (inspected by tests).
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.last.len()
    }

    /// Whether no player is tracked (inspected by tests).
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.last.is_empty()
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // sanitised values are exact
mod tests {
    use super::*;
    use plank_ports::PlayerData;
    use plank_types::BlockPos;

    fn ctx() -> SpawnContext {
        SpawnContext {
            spawn: SpawnPoint {
                pos: BlockPos::new(10, -60, -20),
                yaw: 45.0,
                pitch: 10.0,
                ..Default::default()
            },
            levels: vec![(LevelId::OVERWORLD, Some(Uuid::from_u128(1)))],
            default_mode: GameMode::Adventure,
            forced_mode: None,
            name: "Bot".to_owned(),
        }
    }

    fn stored() -> StoredPlayer {
        StoredPlayer {
            pos: Some([1.5, 64.0, -2.5]),
            rotation: Some([30.0, 15.0]),
            motion: Some([0.1, -0.08, 0.0]),
            on_ground: true,
            dimension: Some(OVERWORLD.to_owned()),
            world_uuid: Some(Uuid::from_u128(1)),
            game_type: Some(0),
            previous_game_type: Some(1),
            selected_slot: 3,
            health: Some(15.0),
            last_death_location: Some(("minecraft:overworld".to_owned(), [1, 2, 3])),
            portal_cooldown: 5,
            ..StoredPlayer::default()
        }
    }

    fn raw() -> Arc<Compound> {
        let mut raw = Compound::new();
        raw.insert("Marker", plank_nbt::Tag::Int(7));
        Arc::new(raw)
    }

    fn load(stored: StoredPlayer) -> Result<PlayerSpawn, SpawnRejection> {
        resolve_spawn(
            PlayerLoadResult::Loaded(Box::new(PlayerData { stored, raw: raw() })),
            1_000,
            &ctx(),
        )
    }

    fn with(edit: impl FnOnce(&mut StoredPlayer)) -> Result<PlayerSpawn, SpawnRejection> {
        let mut s = stored();
        edit(&mut s);
        load(s)
    }

    #[test]
    fn loaded_player_keeps_valid_values() {
        let spawn = load(stored()).unwrap();
        assert_eq!(spawn.pos, Vec3::new(1.5, 64.0, -2.5));
        assert_eq!((spawn.yaw, spawn.pitch), (30.0, 15.0));
        assert_eq!(spawn.motion, [0.1, -0.08, 0.0]);
        assert!(spawn.on_ground);
        assert_eq!(spawn.game_mode, GameMode::Survival);
        assert_eq!(spawn.previous_game_mode, Some(GameMode::Creative));
        assert_eq!(spawn.selected_slot, 3);
        assert_eq!(
            spawn.last_death,
            Some(("minecraft:overworld".to_owned(), [1, 2, 3]))
        );
        assert_eq!(spawn.portal_cooldown, 5);
        assert!(!spawn.saved_dead);
        assert_eq!(spawn.persistence, PlayerPersistence::Normal);
        assert_eq!(spawn.raw, Some(raw()));
        assert_eq!(spawn.login_ms, 1_000);
    }

    /// `force-gamemode`: the forced mode wins over the stored one on a join (the
    /// previous mode is kept), and without it the stored mode stands.
    #[test]
    fn forced_mode_overrides_the_stored_mode_on_join() {
        let mut context = ctx();
        context.forced_mode = Some(GameMode::Adventure);
        let spawn = resolve_spawn(
            PlayerLoadResult::Loaded(Box::new(PlayerData {
                stored: stored(),
                raw: raw(),
            })),
            1_000,
            &context,
        )
        .unwrap();
        assert_eq!(spawn.game_mode, GameMode::Adventure);
        assert_eq!(spawn.previous_game_mode, Some(GameMode::Creative));
        assert!(!spawn.abilities.may_build, "adventure abilities apply");
        // A new player with no stored mode gets the forced one too.
        let spawn = resolve_spawn(
            PlayerLoadResult::Loaded(Box::new(PlayerData {
                stored: StoredPlayer::default(),
                raw: raw(),
            })),
            1_000,
            &context,
        )
        .unwrap();
        assert_eq!(spawn.game_mode, GameMode::Adventure);
        assert_eq!(spawn.previous_game_mode, None);
    }

    #[test]
    fn nan_position_is_rejected() {
        let result = with(|s| s.pos = Some([0.0, f64::NAN, 0.0]));
        assert!(matches!(result, Err(SpawnRejection::InvalidPlayerData(_))));
    }

    #[test]
    fn infinite_position_is_clamped() {
        let spawn = with(|s| s.pos = Some([f64::INFINITY, f64::NEG_INFINITY, -1.0e9])).unwrap();
        assert_eq!(spawn.pos, Vec3::new(3.000_051_2E7, -2.0E7, -3.000_051_2E7));
    }

    #[test]
    fn absent_position_is_the_spawn_block_bottom_centre() {
        let spawn = with(|s| s.pos = None).unwrap();
        assert_eq!(spawn.pos, Vec3::new(10.5, -60.0, -19.5));
    }

    #[test]
    fn yaw_is_raw_and_pitch_is_wrapped_then_clamped() {
        let spawn = with(|s| s.rotation = Some([725.0, 100.0])).unwrap();
        assert_eq!((spawn.yaw, spawn.pitch), (725.0, 90.0));
        let spawn = with(|s| s.rotation = Some([-10.0, -400.0])).unwrap();
        // -400 % 360 = -40 (Java sign rule), inside the clamp.
        assert_eq!((spawn.yaw, spawn.pitch), (-10.0, -40.0));
        let spawn = with(|s| s.rotation = Some([0.0, 370.0])).unwrap();
        assert_eq!(spawn.pitch, 10.0);
    }

    #[test]
    fn non_finite_angles_become_zero() {
        let spawn = with(|s| s.rotation = Some([f32::NAN, f32::INFINITY])).unwrap();
        assert_eq!((spawn.yaw, spawn.pitch), (0.0, 0.0));
    }

    #[test]
    fn missing_rotation_takes_the_spawn_angles() {
        let spawn = with(|s| s.rotation = None).unwrap();
        assert_eq!((spawn.yaw, spawn.pitch), (45.0, 10.0));
    }

    #[test]
    fn fast_motion_components_are_dropped() {
        let spawn = with(|s| s.motion = Some([11.0, -10.0, -10.5])).unwrap();
        assert_eq!(spawn.motion, [0.0, -10.0, 0.0]);
        assert_eq!(with(|s| s.motion = None).unwrap().motion, [0.0; 3]);
    }

    #[test]
    fn selected_slot_outside_the_hotbar_is_rejected() {
        for slot in [9, -1, 300] {
            let result = with(|s| s.selected_slot = slot);
            assert!(
                matches!(result, Err(SpawnRejection::InvalidPlayerData(_))),
                "slot {slot}"
            );
        }
        assert_eq!(with(|s| s.selected_slot = 8).unwrap().selected_slot, 8);
    }

    #[test]
    fn a_dead_player_joins_dead_at_the_saved_place() {
        for health in [0.0, -3.0, f32::NAN] {
            let spawn = with(|s| s.health = Some(health)).unwrap();
            assert!(spawn.saved_dead, "health {health}");
            // The saved position, angles and motion are kept: the death screen's respawn
            // decides where the player appears.
            assert_eq!(spawn.pos, Vec3::new(1.5, 64.0, -2.5));
            assert_eq!((spawn.yaw, spawn.pitch), (30.0, 15.0));
            assert_eq!(spawn.motion, [0.1, -0.08, 0.0]);
            assert_eq!(spawn.level, LevelId::OVERWORLD);
            // The rest of the data is kept.
            assert_eq!(spawn.selected_slot, 3);
            assert_eq!(spawn.persistence, PlayerPersistence::Normal);
        }
        assert!(!with(|s| s.health = None).unwrap().saved_dead);
        assert!(!with(|s| s.health = Some(0.5)).unwrap().saved_dead);
    }

    #[test]
    fn invalid_data_wins_over_a_dead_join() {
        let result = with(|s| {
            s.health = Some(0.0);
            s.pos = Some([f64::NAN, 0.0, 0.0]);
        });
        assert!(result.is_err());
    }

    #[test]
    fn refused_data_joins_read_only_at_the_spawn() {
        let spawn = resolve_spawn(
            PlayerLoadResult::Refused {
                data_version: Some(4903),
                side_files: SideFiles::default(),
            },
            5,
            &ctx(),
        )
        .unwrap();
        assert_eq!(spawn.persistence, PlayerPersistence::ReadOnly);
        assert_eq!(spawn.pos, Vec3::new(10.5, -60.0, -19.5));
        assert_eq!(spawn.game_mode, GameMode::Adventure);
        assert_eq!(spawn.raw, None);
        assert_eq!(spawn.login_ms, 5);
    }

    #[test]
    fn unavailable_data_refuses_the_join() {
        let result = resolve_spawn(
            PlayerLoadResult::Unavailable {
                error: "Access is denied".to_owned(),
            },
            0,
            &ctx(),
        );
        assert_eq!(
            result,
            Err(SpawnRejection::DataUnavailable(
                "Access is denied".to_owned()
            ))
        );
    }

    #[test]
    fn missing_and_corrupt_data_join_as_new_players() {
        for result in [
            PlayerLoadResult::NotFound {
                side_files: SideFiles::default(),
            },
            PlayerLoadResult::Corrupt {
                error: "bad gzip".to_owned(),
                side_files: SideFiles::default(),
            },
        ] {
            let spawn = resolve_spawn(result, 9, &ctx()).unwrap();
            assert_eq!(spawn.persistence, PlayerPersistence::Normal);
            assert_eq!(spawn.pos, Vec3::new(10.5, -60.0, -19.5));
            assert_eq!((spawn.yaw, spawn.pitch), (45.0, 10.0));
            assert_eq!(spawn.game_mode, GameMode::Adventure);
            assert_eq!(spawn.previous_game_mode, None);
            assert_eq!(spawn.selected_slot, 0);
            // Adventure abilities from vanilla defaults.
            assert!(!spawn.abilities.may_build);
            assert_eq!(spawn.raw, None);
        }
    }

    /// The statistics and advancements files load on their own: a player whose `.dat` is
    /// missing or corrupt keeps both files (and the rest statistic read from the statistics
    /// file), so the next save cannot wipe them.
    #[test]
    fn missing_and_corrupt_data_keep_their_side_files() {
        let side_files = plank_ports::SideFiles {
            stats_json: Some("{\"stats\":{}}".to_owned()),
            advancements_json: Some("{\"minecraft:story/root\":{}}".to_owned()),
            time_since_rest: Some(73_500),
        };
        for result in [
            PlayerLoadResult::NotFound {
                side_files: side_files.clone(),
            },
            PlayerLoadResult::Corrupt {
                error: "bad gzip".to_owned(),
                side_files: side_files.clone(),
            },
        ] {
            let spawn = resolve_spawn(result, 9, &ctx()).unwrap();
            assert_eq!(spawn.stats_json, side_files.stats_json);
            assert_eq!(spawn.advancements_json, side_files.advancements_json);
            assert_eq!(spawn.time_since_rest, 73_500);
            assert_eq!(spawn.persistence, PlayerPersistence::Normal);
        }
    }

    #[test]
    fn other_dimension_or_world_lands_in_the_overworld_at_the_saved_position() {
        let nether = with(|s| {
            s.world_uuid = None;
            s.dimension = Some("minecraft:the_nether".to_owned());
        })
        .unwrap();
        assert_eq!(nether.pos, Vec3::new(1.5, 64.0, -2.5));
        let other_world = with(|s| s.world_uuid = Some(Uuid::from_u128(99))).unwrap();
        assert_eq!(other_world.pos, Vec3::new(1.5, 64.0, -2.5));
        // The UUID decides when present, whatever the dimension says.
        let uuid_wins = with(|s| s.dimension = Some("minecraft:the_end".to_owned())).unwrap();
        assert_eq!(uuid_wins.pos, Vec3::new(1.5, 64.0, -2.5));
        for spawn in [nether, other_world, uuid_wins] {
            assert_eq!(spawn.level, LevelId::OVERWORLD);
        }
    }

    /// M12: with the nether and the end loaded, players join the level they were saved in:
    /// by its world UUID first (Paper), by the stored dimension without one; an unknown UUID
    /// lands in the overworld, and a player saved dead joins dead in their saved level.
    #[test]
    fn players_join_the_loaded_level_they_were_saved_in() {
        let mut ctx = ctx();
        ctx.levels.push((LevelId::NETHER, Some(Uuid::from_u128(2))));
        ctx.levels.push((LevelId::END, Some(Uuid::from_u128(3))));
        let place = |edit: &dyn Fn(&mut StoredPlayer)| {
            let mut stored = stored();
            edit(&mut stored);
            resolve_spawn(
                PlayerLoadResult::Loaded(Box::new(PlayerData { stored, raw: raw() })),
                1_000,
                &ctx,
            )
            .unwrap()
        };
        let by_uuid = place(&|s| {
            s.world_uuid = Some(Uuid::from_u128(2));
            s.dimension = Some("minecraft:the_nether".to_owned());
        });
        assert_eq!(by_uuid.level, LevelId::NETHER);
        assert_eq!(by_uuid.pos, Vec3::new(1.5, 64.0, -2.5));
        let uuid_beats_dimension = place(&|s| {
            s.world_uuid = Some(Uuid::from_u128(3));
            s.dimension = Some("minecraft:the_nether".to_owned());
        });
        assert_eq!(uuid_beats_dimension.level, LevelId::END);
        let by_dimension = place(&|s| {
            s.world_uuid = None;
            s.dimension = Some("minecraft:the_end".to_owned());
        });
        assert_eq!(by_dimension.level, LevelId::END);
        let unknown_uuid = place(&|s| s.world_uuid = Some(Uuid::from_u128(99)));
        assert_eq!(unknown_uuid.level, LevelId::OVERWORLD);
        // A player saved dead joins dead in the level they were saved in, at the saved
        // position: the respawn (not the join) decides the respawn point.
        let dead = place(&|s| {
            s.world_uuid = Some(Uuid::from_u128(2));
            s.health = Some(0.0);
        });
        assert!(dead.saved_dead);
        assert_eq!(dead.level, LevelId::NETHER);
        assert_eq!(dead.pos, Vec3::new(1.5, 64.0, -2.5));
    }

    #[test]
    fn game_modes_use_the_zero_out_of_bounds_strategy() {
        assert_eq!(
            with(|s| s.game_type = Some(7)).unwrap().game_mode,
            GameMode::Survival
        );
        assert_eq!(
            with(|s| s.game_type = Some(3)).unwrap().game_mode,
            GameMode::Spectator
        );
        assert_eq!(
            with(|s| s.game_type = None).unwrap().game_mode,
            GameMode::Adventure
        );
        assert_eq!(
            with(|s| s.previous_game_type = Some(9))
                .unwrap()
                .previous_game_mode,
            Some(GameMode::Survival)
        );
        assert_eq!(
            with(|s| s.previous_game_type = Some(-1))
                .unwrap()
                .previous_game_mode,
            Some(GameMode::Survival)
        );
        assert_eq!(
            with(|s| s.previous_game_type = None)
                .unwrap()
                .previous_game_mode,
            None
        );
        assert_eq!(game_type_by_id(2), GameMode::Adventure);
        assert_eq!(game_type_by_id(i32::MIN), GameMode::Survival);
    }

    #[test]
    fn creative_keeps_flying_and_other_modes_follow_vanilla() {
        let flying = StoredAbilities {
            flying: true,
            fly_speed: 0.1,
            walk_speed: 0.2,
            ..StoredAbilities::default()
        };
        let creative = abilities_for(GameMode::Creative, flying);
        assert!(creative.flying && creative.may_fly && creative.instabuild);
        assert!(creative.invulnerable && creative.may_build);
        assert_eq!((creative.fly_speed, creative.walk_speed), (0.1, 0.2));
        assert_eq!(abilities_flags(&creative), 0b1111);

        let creative_grounded = abilities_for(GameMode::Creative, StoredAbilities::default());
        assert!(!creative_grounded.flying);
        assert_eq!(abilities_flags(&creative_grounded), 1 | 4 | 8);

        let survival = abilities_for(GameMode::Survival, flying);
        assert!(!survival.flying && !survival.may_fly && !survival.invulnerable);
        assert!(survival.may_build);
        assert_eq!(abilities_flags(&survival), 0);

        let adventure = abilities_for(GameMode::Adventure, flying);
        assert!(!adventure.may_build && !adventure.flying);

        let spectator = abilities_for(GameMode::Spectator, StoredAbilities::default());
        assert!(spectator.flying && spectator.may_fly && spectator.invulnerable);
        assert!(!spectator.instabuild && !spectator.may_build);
        assert_eq!(abilities_flags(&spectator), 1 | 2 | 4);

        // Through resolve_spawn: a creative player saved flying is still flying.
        let spawn = with(|s| {
            s.game_type = Some(1);
            s.abilities = flying;
        })
        .unwrap();
        assert!(spawn.abilities.flying);
    }

    #[test]
    fn save_schedule_is_rolling_and_capped_oldest_first() {
        let mut schedule = PlayerSaveSchedule::new(100, 2);
        schedule.joined(3, 10);
        schedule.joined(1, 20);
        schedule.joined(2, 20);
        schedule.joined(4, 50);
        assert_eq!(schedule.len(), 4);
        assert!(schedule.due(109).is_empty());
        // At 120 three players are due but the cap is 2: the oldest (3), then the tie by id.
        assert_eq!(schedule.due(120), [3, 1]);
        assert_eq!(schedule.due(121), [2]);
        assert!(schedule.due(149).is_empty());
        assert_eq!(schedule.due(150), [4]);
        // The saved players are due again one period after their save; both were saved at
        // tick 120, so the tie goes to the lower connection id.
        assert!(schedule.due(219).is_empty());
        assert_eq!(schedule.due(220), [1, 3]);
        assert_eq!(schedule.due(221), [2]);
    }

    #[test]
    fn save_schedule_forgets_players_who_left_and_restarts_on_rejoin() {
        let mut schedule = PlayerSaveSchedule::new(10, 20);
        schedule.joined(1, 0);
        schedule.joined(2, 0);
        schedule.left(1);
        schedule.left(7); // unknown: ignored
        assert_eq!(schedule.due(10), [2]);
        schedule.joined(2, 15);
        assert!(schedule.due(20).is_empty());
        assert_eq!(schedule.due(25), [2]);
        schedule.left(2);
        assert!(schedule.is_empty());
        assert!(schedule.due(1_000).is_empty());
    }

    #[test]
    fn save_schedule_with_period_zero_is_disabled() {
        let mut schedule = PlayerSaveSchedule::new(0, 20);
        schedule.joined(1, 0);
        assert!(schedule.due(1_000_000).is_empty());
    }
}
