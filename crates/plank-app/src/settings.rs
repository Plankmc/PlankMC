//! Application settings (mapped from `server.properties` by the composition root).

use plank_data::game_version::GameVersion;
use plank_game::world::ticks::level::DEFAULT_MAX_TICKS;
use plank_types::{Difficulty, GameMode, TextComponent};

use crate::game::light::LightSettings;

/// Vanilla's default `command-spam-threshold-seconds`.
pub const DEFAULT_COMMAND_SPAM_THRESHOLD_SECONDS: i32 = 10;
/// Vanilla's default `chat-spam-threshold-seconds`.
pub const DEFAULT_CHAT_SPAM_THRESHOLD_SECONDS: i32 = 10;

/// Everything the application needs to know about how the server is configured.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "mirrors the independent boolean keys of server.properties"
)]
pub struct ServerSettings {
    /// Message of the day shown in the server list.
    pub motd: TextComponent,
    /// Maximum number of players.
    pub max_players: u32,
    /// Whether players authenticate with Mojang.
    pub online_mode: bool,
    /// Whether the login pipeline authenticates players: vanilla `online-mode` or an
    /// effectively enabled proxy that does (design D5; frozen for W1).
    pub proxy_online_mode: bool,
    /// Whether the server enforces secure (signed) chat.
    pub enforce_secure_profile: bool,
    /// View distance in chunks. It also sizes the loaded area around each player (R70).
    pub view_distance: u8,
    /// Simulation distance in chunks.
    pub simulation_distance: u8,
    /// Default game mode for new players, and the `GameType` written to the level data. When
    /// a world is created it is also the world's game mode.
    pub game_mode: GameMode,
    /// `force-gamemode` (vanilla `server.properties`, default false): joining
    /// players are forced into `game_mode`, and changing it enforces it online.
    pub force_gamemode: bool,
    /// Difficulty used when a world is **created**; a running world uses the stored one.
    pub difficulty: Difficulty,
    /// Hardcore flag used when a world is **created**; a running world uses the stored one.
    pub hardcore: bool,
    /// Seed used when a world is **created**; a running world uses the stored one.
    pub seed: i64,
    /// Server icon as `data:image/png;base64,...`.
    pub favicon: Option<String>,
    /// Brand sent to clients (shown in the F3 screen).
    pub brand: String,
    /// Chunk lifecycle and save pacing.
    pub storage: StorageTuning,
    /// `allow-flight` (vanilla `server.properties`, default false): players floating for
    /// more than 80 ticks are not kicked for flying.
    pub allow_flight: bool,
    /// Spigot's `settings.moved-too-quickly-multiplier` (default 10.0): the speed term of
    /// Paper's "moved too quickly" check is `(multiplier * packets * speed)²`. Not read from
    /// any file yet (M4 design D2).
    pub moved_too_quickly_multiplier: f64,
    /// Spigot's `settings.moved-wrongly-threshold` (default 0.0625). The "moved wrongly"
    /// check uses its own constant of the same value; this field is not read from any file
    /// yet (M4 design D2, D18).
    pub moved_wrongly_threshold: f64,
    /// Spigot's `entity-tracking-range.players` in blocks (default 128). Not read from any
    /// file yet (M4 design D2).
    pub entity_tracking_range_players: u32,
    /// Paper's `entity-broadcast-range-percentage` (default 100), applied to the tracking
    /// range. Not read from any file yet (M4 design D2).
    pub entity_broadcast_range_percentage: u32,
    /// `white-list` (vanilla default true; `plank-config` writes false into existing files
    /// that lack the key, M6 D15): only whitelisted players and ops may join.
    pub white_list: bool,
    /// `enforce-whitelist` (default false): unlisted players are kicked when the whitelist
    /// changes.
    pub enforce_whitelist: bool,
    /// `op-permission-level` (0-4, default 4): the level `/op` gives a new operator.
    pub op_permission_level: u8,
    /// `function-permission-level` (0-4, default 2): the level of data pack functions.
    pub function_permission_level: u8,
    /// `broadcast-console-to-ops` (default true): console command feedback reaches ops.
    pub broadcast_console_to_ops: bool,
    /// `broadcast-rcon-to-ops` (default true): RCON command feedback reaches ops.
    pub broadcast_rcon_to_ops: bool,
    /// `command-spam-threshold-seconds` (vanilla default 10): the command spam counter rises
    /// by 20 per command and its threshold is 20 × this, so a non-operator is kicked at the
    /// (10 × this)th command of a burst.
    pub command_spam_threshold_seconds: i32,
    /// `chat-spam-threshold-seconds` (vanilla default 10): the same for chat messages.
    pub chat_spam_threshold_seconds: i32,
    /// `spawn-protection` (default 16): the square radius around the world spawn where only
    /// operators may break blocks; 0 or less turns it off, and so does an empty op list.
    pub spawn_protection: i32,
    /// `player-idle-timeout` (default 0, off): minutes without a counted action after
    /// which a player is kicked; `/setidletimeout` changes the running value.
    pub player_idle_timeout: i32,
    /// `max-chained-neighbor-updates` (default 1 000 000): the most neighbour updates one chain
    /// may run before the rest is skipped; negative for no limit.
    pub max_chained_neighbor_updates: i32,
    /// The `[light]` table of `plank.toml` (M8 D34, D36): the lighting step's budget and
    /// whether computed light is saved as trusted. Pregeneration reads it too.
    pub light: LightSettings,
    /// `plank.toml [ticks] max-block-ticks` (M9 D4; Paper's world setting of the same name,
    /// default 65 536): the most scheduled block ticks one game tick runs; the rest wait for
    /// the next tick. Values below 1 count as 1.
    pub max_block_ticks: usize,
    /// `plank.toml [ticks] max-fluid-ticks` (M9 D4, default 65 536): the same cap for
    /// scheduled fluid ticks.
    pub max_fluid_ticks: usize,
    /// `plank.toml [command-blocks] permissions-level` (default 2, clamped to 0..=4):
    /// the permission level command-block and command-cart sources run at (vanilla's
    /// gamemaster set; Paper's world setting of the same name).
    pub command_block_permissions_level: u8,
    /// Lockstep test mode (ADR 0029), off (`None`) by default: the folder the per-tick dumps
    /// of `/lockstep begin` are written to. With it set the server registers the test-only
    /// `/lockstep` command; nothing in normal play reads it.
    pub lockstep: Option<std::path::PathBuf>,
    /// The Minecraft release this server speaks (M15): its protocol is accepted in the
    /// handshake and advertised in the status. Default 26.3.
    pub game_version: GameVersion,
    /// `status-contact-details`: contact text in the status answer; empty or absent leaves
    /// the `contact` field out.
    pub status_contact_details: Option<String>,
    /// `hide-online-players` (vanilla `server.properties`, default false): the server-list
    /// sample lists nobody.
    pub hide_online_players: bool,
    /// The server resource pack (`resource-pack` and friends), pushed during configuration;
    /// `None` when no pack is configured.
    pub resource_pack: Option<ServerResourcePack>,
    /// `max-world-size` (default 29 999 984, clamped 1..=29 999 984 by the reader): the
    /// overworld border's absolute maximum. Paper applies it to the overworld only.
    pub max_world_size: i32,
    /// `log-ips` (default true): player addresses in log lines; false hides them.
    pub log_ips: bool,
    /// `max-tick-time` in millis (default 60 000): past this overdue, the watchdog halts
    /// the server; zero or negative disables it.
    pub max_tick_time_ms: i64,
    /// `pause-when-empty-seconds` (Paper's default -1, off): after this many seconds
    /// without a player the world stops ticking (connections still run).
    pub pause_when_empty_seconds: i32,
    /// `command-spam-threshold-seconds` (default 10): the command throttler's threshold
    /// is 20 times this many ticks.
    pub command_spam_threshold_seconds: i32,
    /// `chat-spam-threshold-seconds` (default 10): the chat throttler's threshold is
    /// 20 times this many ticks.
    pub chat_spam_threshold_seconds: i32,
    /// `bug-report-link`, validated: the bug report server link offered in configuration.
    pub bug_report_link: Option<String>,
    /// `plank.toml [portals] portal-search-radius` (Paper's `environment` key, default
    /// 128): the nether portal search radius in the destination level, before the
    /// into-the-nether scaling division.
    pub portal_search_radius: i32,
    /// `plank.toml [portals] portal-create-radius` (default 16): the spiral radius when a
    /// portal is built at the destination.
    pub portal_create_radius: i32,
    /// `plank.toml [portals] portal-search-vanilla-dimension-scaling` (default true):
    /// into the nether, the search radius is divided by the nether's coordinate scale.
    pub portal_search_vanilla_dimension_scaling: bool,
    /// `plank.toml [portals] nether-ceiling-void-damage-height` (Paper's int-or-disabled,
    /// disabled by default): the Y at or above which the nether hurts like the void,
    /// portals stop linking, and no portal is built.
    pub nether_ceiling_void_damage_height: Option<i32>,
    /// `plank.toml [portals] enable-zombie-pigmen-portal-spawns` (Spigot's switch,
    /// default true): nether portals spawn zombified piglins on their random tick.
    pub enable_zombie_pigmen_portal_spawns: bool,
    /// `plank.toml [portals] nerf-pigmen-from-nether-portals` (Paper's switch, default
    /// false): portal-spawned piglins come out unaware.
    pub nerf_pigmen_from_nether_portals: bool,
    /// `plank.toml [portals] disable-end-credits` (Paper's `misc` switch, default
    /// false): leaving the End marks the credits seen instead of showing them.
    pub disable_end_credits: bool,
}

/// The server resource pack to offer in the configuration phase. The prompt is the raw
/// component JSON from `resource-pack-prompt` (empty when unset), parsed where the
/// configuration plan is built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerResourcePack {
    /// Pack id.
    pub id: uuid::Uuid,
    /// Pack URL.
    pub url: String,
    /// Pack SHA-1 as configured (empty when none).
    pub hash: String,
    /// `require-resource-pack`: declining disconnects, in configuration and in play.
    pub required: bool,
    /// `resource-pack-prompt` as raw JSON text.
    pub prompt: String,
}

impl ServerSettings {
    /// `entity-broadcast-range-percentage` as the tracking arithmetic's `i32` (the reader
    /// already clamps it to 10..=1000; 100 when a hand-built settings value overflows).
    pub fn broadcast_range_percentage(&self) -> i32 {
        i32::try_from(self.entity_broadcast_range_percentage).unwrap_or(100)
    }
}

impl Default for ServerSettings {
    /// Vanilla's `server.properties` defaults (Spigot's and Paper's for their settings).
    fn default() -> Self {
        Self {
            motd: TextComponent::text("A Minecraft Server"),
            max_players: 20,
            online_mode: true,
            proxy_online_mode: false,
            enforce_secure_profile: true,
            view_distance: 10,
            simulation_distance: 10,
            game_mode: GameMode::Survival,
            force_gamemode: false,
            difficulty: Difficulty::Easy,
            hardcore: false,
            seed: 0,
            favicon: None,
            brand: "Plank".to_owned(),
            storage: StorageTuning::default(),
            allow_flight: false,
            moved_too_quickly_multiplier: 10.0,
            moved_wrongly_threshold: 0.0625,
            entity_tracking_range_players: 128,
            entity_broadcast_range_percentage: 100,
            white_list: true,
            enforce_whitelist: false,
            op_permission_level: 4,
            function_permission_level: 2,
            broadcast_console_to_ops: true,
            broadcast_rcon_to_ops: true,
            command_spam_threshold_seconds: DEFAULT_COMMAND_SPAM_THRESHOLD_SECONDS,
            chat_spam_threshold_seconds: DEFAULT_CHAT_SPAM_THRESHOLD_SECONDS,
            spawn_protection: 16,
            player_idle_timeout: 0,
            max_chained_neighbor_updates: 1_000_000,
            light: LightSettings::default(),
            max_block_ticks: DEFAULT_MAX_TICKS,
            max_fluid_ticks: DEFAULT_MAX_TICKS,
            command_block_permissions_level: 2,
            lockstep: None,
            game_version: GameVersion::default(),
            status_contact_details: None,
            hide_online_players: false,
            resource_pack: None,
            max_world_size: 29_999_984,
            log_ips: true,
            max_tick_time_ms: 60_000,
            pause_when_empty_seconds: -1,
            command_spam_threshold_seconds: 10,
            chat_spam_threshold_seconds: 10,
            bug_report_link: None,
            portal_search_radius: 128,
            portal_create_radius: 16,
            portal_search_vanilla_dimension_scaling: true,
            nether_ceiling_void_damage_height: None,
            enable_zombie_pigmen_portal_spawns: true,
            nerf_pigmen_from_nether_portals: false,
            disable_end_credits: false,
        }
    }
}

/// How the chunk lifecycle paces loads, generation, unloads and saves.
///
/// The defaults are vanilla's and Paper's values (cited per field). They are settings rather
/// than constants so tests can shrink delays and periods instead of running thousands of
/// ticks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StorageTuning {
    /// Ticks a chunk nobody needs stays loaded before it unloads (R74).
    pub chunk_unload_delay_ticks: u64,
    /// The least number of due chunks unloaded per tick (R74).
    pub min_chunk_unloads_per_tick: usize,
    /// The share of the due chunks unloaded per tick when that is more than the minimum
    /// (R74: `max(50, round(0.05 * due))`).
    pub chunk_unload_fraction: f64,
    /// Ticks between saves of a loaded chunk (R75), between level saves (R76) and between
    /// rolling player saves (R66). Vanilla's autosave period is 6000 ticks (5 minutes).
    pub autosave_period_ticks: u64,
    /// At most this many dirty chunks are autosaved per tick (R75; Moonrise saves 24).
    pub max_autosave_chunks_per_tick: usize,
    /// At most this many players are saved per tick by the rolling save (R66).
    pub max_player_saves_per_tick: usize,
    /// Chunk loads one player may have in flight; 0 picks Paper's automatic value
    /// `max(5, (2(vd+1)+1)²/5)` (R73).
    pub max_concurrent_loads_per_player: usize,
    /// Chunk loads all players together may have in flight (R73).
    pub max_in_flight_chunk_loads: usize,
    /// Chunks generated per tick at most, so a burst of missing chunks cannot stall a tick.
    pub max_generations_per_tick: usize,
    /// Above this many pending storage writes, autosave pauses (R75) and pregeneration waits
    /// (R83).
    pub max_pending_writes: usize,
    /// Ticks a joining player waits for their stored data before the join is abandoned.
    pub player_load_timeout_ticks: u64,
}

impl Default for StorageTuning {
    fn default() -> Self {
        Self {
            chunk_unload_delay_ticks: 200,
            min_chunk_unloads_per_tick: 50,
            chunk_unload_fraction: 0.05,
            autosave_period_ticks: 6000,
            max_autosave_chunks_per_tick: 24,
            max_player_saves_per_tick: 20,
            max_concurrent_loads_per_player: 0,
            max_in_flight_chunk_loads: 512,
            max_generations_per_tick: 64,
            max_pending_writes: 2048,
            player_load_timeout_ticks: 600,
        }
    }
}

impl StorageTuning {
    /// The per-player in-flight load cap for a server view distance (R73): the configured
    /// value, or Paper's automatic `max(5, (2(vd+1)+1)²/5)` when it is 0 (105 at vd 10).
    pub fn loads_per_player(&self, view_distance: u8) -> usize {
        if self.max_concurrent_loads_per_player > 0 {
            return self.max_concurrent_loads_per_player;
        }
        let side = 2 * (usize::from(view_distance) + 1) + 1;
        (side * side / 5).max(5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_load_cap_matches_paper() {
        let tuning = StorageTuning::default();
        assert_eq!(tuning.loads_per_player(10), 105);
        assert_eq!(tuning.loads_per_player(2), 9);
        // The floor of 5: at vd 0 the formula gives 9 / 5 = 1.
        assert_eq!(tuning.loads_per_player(0), 5);
        let fixed = StorageTuning {
            max_concurrent_loads_per_player: 7,
            ..StorageTuning::default()
        };
        assert_eq!(fixed.loads_per_player(10), 7);
    }
}
