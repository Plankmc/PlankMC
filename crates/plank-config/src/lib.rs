//! # plank-config
//!
//! **Layer:** adapter.
//!
//! Reads and writes `server.properties` with vanilla's keys and defaults, so an existing
//! vanilla or Paper `server.properties` works unchanged. Keys Plank does not use yet are kept
//! when the file is rewritten.
//!
//! Plank-only keys use the `plank-` prefix and are read but never written, so a
//! `server.properties` Plank creates or completes stays exactly what vanilla would write.
//!
//! One exception to vanilla defaults: `white-list` defaults to `false`, in a new file and in an
//! existing file that lacks the key (the official server and Paper write `true`). A value written
//! in the file is kept.
//!
//! Runtime changes (`/whitelist on|off` rewrites `white-list`) go through [`set_property`],
//! run off the game thread by [`PropertiesWriter`] (the `ServerPropertiesStore` port).
//!
//! `plank.toml` holds Plank-only settings (proxy forwarding, the auth discovery URL, light, tick
//! caps and which levels load). It is
//! read when present and never created, so a server folder Plank did not configure stays clean.
//!
//! The files of a Paper server are read and never written: the proxy settings `plank.toml`
//! leaves out come from them, and [`ignored_settings`] reports what else they ask for.

#![forbid(unsafe_code)]

mod ignored;
mod paper;
mod plank_toml;
mod properties;
mod writer;
mod yaml;

use std::fs;
use std::path::Path;

use md5::Digest;
use plank_types::{Difficulty, GameMode};
use tracing::{info, warn};

pub use ignored::{EffectiveSettings, IgnoredReport, IgnoredSetting, ignored_settings};
pub use paper::{NamedContainer, WorldContainer, WorldContainers, world_containers};
pub use plank_toml::{
    AuthConfig, BungeeConfig, DEFAULT_CONNECTION_THROTTLE_MS, DEFAULT_LIGHT_CHUNKS_PER_TICK,
    DEFAULT_MAX_TICKS, LevelsConfig, LightConfig, NetherCeilingHeight, NetworkConfig, PlankConfig,
    PortalsConfig, ProxiesConfig, TechnicalConfig, TicksConfig, VelocityConfig, WorldCopyPolicy,
    WorldSettings,
};
pub use plank_types::UnsupportedSettings;
pub use properties::Properties;
pub use writer::{PropertiesWriter, set_property};

/// Errors while loading configuration.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: String,
        /// The I/O error.
        source: std::io::Error,
    },
    /// A value has the wrong type.
    #[error("server.properties: invalid value `{value}` for `{key}`")]
    InvalidValue {
        /// The key.
        key: String,
        /// The raw value.
        value: String,
    },
    /// `plank.toml` is malformed or does not match the configuration schema.
    ///
    /// Only the path, a safe location and a category are kept. The raw
    /// [`toml::de::Error`] renders the offending source line, which may contain a secret.
    #[error("{path}: {location}: {kind}{detail}")]
    Toml {
        /// The file.
        path: String,
        /// `line N, column M`, or `unknown location` when the parser has no span.
        location: String,
        /// The safe error category.
        kind: TomlErrorKind,
        /// The key and what it may hold, ready to follow the category; empty when the file
        /// is not valid TOML. It holds no value of the file but a wrong release name.
        detail: String,
    },
    /// A file of a Paper server that decides who may connect cannot be read or understood.
    ///
    /// The text never quotes the file, which may hold the Velocity secret.
    #[error(
        "{path}: {problem}. Plank does not start without knowing the proxy settings: correct \
         the file or move it away"
    )]
    PaperFile {
        /// The file.
        path: String,
        /// What is wrong with it.
        problem: String,
    },
    /// A file that names the folder of the worlds cannot be understood.
    #[error(
        "{path}: {problem}. Plank does not start without knowing where the worlds are: \
         correct the file or move it away"
    )]
    WorldContainer {
        /// The file.
        path: String,
        /// What is wrong with it.
        problem: String,
    },
}

/// A redacted category for a `plank.toml` parse or schema error.
///
/// This never contains source text, key values or parser messages, so formatting an error
/// cannot leak the Velocity secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TomlErrorKind {
    /// Malformed TOML syntax.
    Syntax,
    /// A key the configuration schema does not define.
    UnknownKey,
    /// A key the schema requires is absent.
    MissingKey,
    /// A value with the wrong type or an invalid value.
    InvalidValue,
    /// A key defined more than once.
    DuplicateKey,
}

impl std::fmt::Display for TomlErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Syntax => "invalid TOML syntax",
            Self::UnknownKey => "unknown configuration key",
            Self::MissingKey => "missing configuration key",
            Self::InvalidValue => "invalid configuration value",
            Self::DuplicateKey => "duplicate configuration key",
        };
        f.write_str(text)
    }
}

/// The subset of `server.properties` Plank uses, with vanilla defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "mirrors the independent boolean keys of server.properties"
)]
pub struct ServerProperties {
    /// `server-ip` (empty = all interfaces).
    pub server_ip: String,
    /// `server-port`.
    pub server_port: u16,
    /// `motd`.
    pub motd: String,
    /// `max-players`.
    pub max_players: u32,
    /// `online-mode`.
    pub online_mode: bool,
    /// `prevent-proxy-connections`: the client's IP is sent to `hasJoined`.
    pub prevent_proxy_connections: bool,
    /// `enforce-secure-profile`.
    pub enforce_secure_profile: bool,
    /// `accepts-transfers`: login intents with `Transfer` are accepted.
    pub accepts_transfers: bool,
    /// `view-distance`.
    pub view_distance: u8,
    /// `simulation-distance`.
    pub simulation_distance: u8,
    /// `gamemode`.
    pub game_mode: GameMode,
    /// `force-gamemode`: every joining player is forced into the default game mode,
    /// and `/defaultgamemode` enforces it on the online players too.
    pub force_gamemode: bool,
    /// `difficulty`.
    pub difficulty: Difficulty,
    /// `hardcore`.
    pub hardcore: bool,
    /// `level-name`.
    pub level_name: String,
    /// `level-seed` (empty = random).
    pub level_seed: String,
    /// `level-type`.
    pub level_type: String,
    /// `generator-settings`: the JSON text, exactly as configured (empty when the key is
    /// absent or empty). Vanilla parses it as a JSON object when the properties are read,
    /// so text that is not a JSON object is an invalid value here; the flat settings it
    /// describes are decoded only when a flat world is created.
    pub generator_settings: String,
    /// `generate-structures`: whether a new world stores `generate_structures` on (default
    /// true). Only read when a world is created; an existing world keeps its stored flag.
    pub generate_structures: bool,
    /// `network-compression-threshold` (negative = disabled).
    pub network_compression_threshold: i32,
    /// `region-file-compression` as written (`deflate`, `gzip`, `none` or `lz4` in vanilla).
    ///
    /// Kept raw: an invalid value is not a startup error in vanilla but a warning followed by
    /// deflate (R6), and the storage adapter that knows the algorithms does that mapping.
    pub region_file_compression: String,
    /// `allow-flight`: floating players are not kicked for flying.
    pub allow_flight: bool,
    /// `sync-chunk-writes`. Read for completeness and ignored, as in Paper (R5): region
    /// writes are synced when the file is closed, not on every write.
    pub sync_chunk_writes: bool,
    /// `white-list`: only listed players (and ops) may join. See [`WHITE_LIST_KEY`] for the
    /// default.
    pub white_list: bool,
    /// `enforce-whitelist`: players no longer listed are kicked when the whitelist changes.
    pub enforce_whitelist: bool,
    /// `op-permission-level` (0-4, out-of-range values clamped): the level `/op` gives.
    pub op_permission_level: u8,
    /// `function-permission-level` (0-4, clamped): the level of data pack functions. Read for
    /// completeness.
    pub function_permission_level: u8,
    /// `broadcast-console-to-ops`: console command feedback is shown to online ops.
    pub broadcast_console_to_ops: bool,
    /// `broadcast-rcon-to-ops`: RCON command feedback is shown to online ops.
    pub broadcast_rcon_to_ops: bool,
    /// `command-spam-threshold-seconds` (vanilla default 10): the command spam counter rises
    /// by 20 per command and a non-operator at 20 × this is kicked.
    pub command_spam_threshold_seconds: i32,
    /// `chat-spam-threshold-seconds` (vanilla default 10): the same for chat messages.
    pub chat_spam_threshold_seconds: i32,
    /// `enable-rcon`.
    pub enable_rcon: bool,
    /// `rcon.port`.
    pub rcon_port: u16,
    /// `rcon.password` (empty disables RCON, with a warning, as in vanilla).
    pub rcon_password: String,
    /// `rcon.ip`: the address the remote console listens on. When the key is absent this is
    /// `server_ip` (vanilla before Paper's key); a present but empty value means all
    /// interfaces, like an empty `server_ip`.
    pub rcon_ip: String,
    /// `spawn-protection`: the square radius around the world spawn where only operators may
    /// break or place blocks (vanilla `isUnderSpawnProtection`). Zero or less disables it;
    /// it also applies only while the operator list is not empty. Kept raw, like vanilla.
    pub spawn_protection: i32,
    /// `player-idle-timeout`: minutes without a counted action after which a player is
    /// kicked (`multiplayer.disconnect.idling`); 0 disables. Kept raw, like vanilla.
    pub player_idle_timeout: i32,
    /// `max-chained-neighbor-updates`: the most neighbour updates one chain may run before
    /// the rest are dropped (vanilla `CollectingNeighborUpdater`). Negative means no limit.
    pub max_chained_neighbor_updates: i32,
    /// `max-world-size`: the world border's absolute maximum edge distance, clamped to
    /// 1..=29 999 984 like vanilla's validator (applied to the overworld, as Paper does).
    pub max_world_size: i32,
    /// `log-ips`: log player addresses (false hides them as `IP hidden`, as vanilla does).
    pub log_ips: bool,
    /// `max-tick-time`: millis a single tick may take before the watchdog stops the
    /// server (60 000 by default; zero or negative disables the watchdog).
    pub max_tick_time: i64,
    /// `enable-status`: answer server list pings (false ignores status requests).
    pub enable_status: bool,
    /// `pause-when-empty-seconds`: pause ticking after this many empty seconds
    /// (Paper's default -1 disables; zero or less disables).
    pub pause_when_empty_seconds: i32,
    /// `entity-broadcast-range-percentage`: tracking ranges scaled by this percent,
    /// clamped to 10..=1000 like vanilla's validator.
    pub entity_broadcast_range_percentage: i32,
    /// `bug-report-link`: the bug report server link as written (validated where the
    /// settings are mapped, matching vanilla's startup parse).
    pub bug_report_link: String,
    /// `plank-pregen-radius`: the pregeneration radius in chunks for a newly created world
    /// (R80, R81); `None` when the key is absent, leaving the launcher's default. Never
    /// written to the file.
    pub pregen_radius: Option<u32>,
    /// `allow-nether`: whether the nether level is loaded at all (Paper's `enable-nether`).
    /// See [`ALLOW_NETHER_KEY`].
    pub allow_nether: bool,
    /// `allowed-connection-ids`: the raw comma list of connection ids (`_id` in the handshake
    /// host's query) that may connect; empty means everybody (26.4's
    /// `DedicatedServer.acceptsConnection`).
    pub allowed_connection_ids: String,
    /// `status-contact-details`: contact text in the status answer; empty means no
    /// `contact` field (26.4's `ServerStatus`).
    pub status_contact_details: String,
    /// `hide-online-players`: the server-list sample lists nobody (the online count
    /// still reports the real number).
    pub hide_online_players: bool,
    /// `plank-max-connections`: the most connections open at once in total (status, login
    /// and play); 0 means no limit. Read but never written (a Plank-only limit).
    pub max_connections: u32,
    /// `plank-max-connections-per-ip`: the most connections open at once from one client
    /// address; 0 means no limit. Read but never written.
    pub max_connections_per_ip: u32,
    /// `plank-max-pending-connections`: the most connections that have not yet reached play,
    /// in total; 0 means no limit. Read but never written.
    pub max_pending_connections: u32,
    /// `plank-max-pending-connections-per-ip`: the same for one client address; 0 means no
    /// limit. Read but never written.
    pub max_pending_connections_per_ip: u32,
    /// The server resource pack (`resource-pack` and friends): `None` when no URL is
    /// configured or the id cannot be parsed, as vanilla's pack info builder.
    pub resource_pack: Option<ResourcePackInfo>,
}

/// The server resource pack from `server.properties`, as vanilla's pack info record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourcePackInfo {
    /// Pack id: `resource-pack-id`, or the name-based UUID of the URL when absent.
    pub id: uuid::Uuid,
    /// `resource-pack`: the pack URL.
    pub url: String,
    /// `resource-pack-sha1` (or the legacy `resource-pack-hash` when that is empty);
    /// empty when neither is set. Kept as written, even when it is not a SHA-1.
    pub hash: String,
    /// `require-resource-pack`: declining the pack disconnects the client.
    pub required: bool,
    /// `resource-pack-prompt`: the raw component JSON, empty when unset. Parsed where the
    /// configuration plan is built.
    pub prompt: String,
}

/// The nether switch. Vanilla 26.3 no longer has this key and Paper moves it into its global
/// configuration (`misc.enable-nether`, read only from there afterwards), so Plank reads it
/// here but never writes it: absent means on, and a present value is on only when it is
/// exactly `true`, as Paper's migration reads it. Off, the nether is neither loaded, ticked,
/// listed at login nor saved, as on Paper.
pub const ALLOW_NETHER_KEY: &str = "allow-nether";

/// The Plank-only key holding the pregeneration radius (read, never written).
pub const PREGEN_RADIUS_KEY: &str = "plank-pregen-radius";

/// The Plank-only key holding the total connection cap (read, never written).
pub const MAX_CONNECTIONS_KEY: &str = "plank-max-connections";

/// The Plank-only key holding the per-address connection cap (read, never written).
pub const MAX_CONNECTIONS_PER_IP_KEY: &str = "plank-max-connections-per-ip";

/// The Plank-only key capping the connections that have not reached play (read, never written).
pub const MAX_PENDING_CONNECTIONS_KEY: &str = "plank-max-pending-connections";

/// The Plank-only key capping them per address (read, never written).
pub const MAX_PENDING_CONNECTIONS_PER_IP_KEY: &str = "plank-max-pending-connections-per-ip";

/// The default when [`MAX_PENDING_CONNECTIONS_KEY`] is absent.
pub const DEFAULT_MAX_PENDING_CONNECTIONS: u32 = 512;

/// The default when [`MAX_PENDING_CONNECTIONS_PER_IP_KEY`] is absent.
pub const DEFAULT_MAX_PENDING_CONNECTIONS_PER_IP: u32 = 32;

/// The default total connection cap when [`MAX_CONNECTIONS_KEY`] is absent: far past any
/// normal server, so it never affects ordinary play.
pub const DEFAULT_MAX_CONNECTIONS: u32 = 4096;

/// The default per-address connection cap when [`MAX_CONNECTIONS_PER_IP_KEY`] is absent.
pub const DEFAULT_MAX_CONNECTIONS_PER_IP: u32 = 1024;

/// The largest accepted `plank-pregen-radius`: no chunk lies farther than 1 875 000 chunks
/// from the origin (vanilla clamps positions to ±3.0E7 blocks), so a larger radius is a typo.
pub const MAX_PREGEN_RADIUS: u32 = 1_875_000;

/// UTF-8's byte order mark.
const BYTE_ORDER_MARK: &[u8] = b"\xef\xbb\xbf";

/// The whitelist key. Its default is `false`, unlike vanilla's (see the crate docs).
pub const WHITE_LIST_KEY: &str = "white-list";

/// Vanilla defaults (`DedicatedServerProperties`), as written to a new `server.properties`.
const DEFAULTS: &[(&str, &str)] = &[
    ("accepts-transfers", "false"),
    ("allow-flight", "false"),
    ("allowed-connection-ids", ""),
    ("broadcast-console-to-ops", "true"),
    ("broadcast-rcon-to-ops", "true"),
    ("bug-report-link", ""),
    ("chat-spam-threshold-seconds", "10"),
    ("command-spam-threshold-seconds", "10"),
    ("difficulty", "easy"),
    ("enable-code-of-conduct", "false"),
    ("enable-jmx-monitoring", "false"),
    ("enable-legacy-status", "true"),
    ("enable-query", "false"),
    ("enable-rcon", "false"),
    ("enable-status", "true"),
    ("enforce-secure-profile", "true"),
    ("enforce-whitelist", "false"),
    ("entity-broadcast-range-percentage", "100"),
    ("function-permission-level", "2"),
    ("force-gamemode", "false"),
    ("gamemode", "survival"),
    ("generate-structures", "true"),
    ("generator-settings", "{}"),
    ("hardcore", "false"),
    ("hide-online-players", "false"),
    ("initial-disabled-packs", ""),
    ("initial-enabled-packs", "vanilla"),
    ("key-rotation-period-seconds", "60"),
    ("level-name", "world"),
    ("level-seed", ""),
    ("level-type", "minecraft\\:normal"),
    ("log-ips", "true"),
    ("management-server-allowed-origins", ""),
    ("management-server-enabled", "false"),
    ("management-server-host", "localhost"),
    ("management-server-port", "0"),
    ("management-server-tls-enabled", "true"),
    ("management-server-tls-keystore", ""),
    ("management-server-tls-keystore-password", ""),
    ("max-chained-neighbor-updates", "1000000"),
    ("max-players", "20"),
    ("max-tick-time", "60000"),
    ("max-world-size", "29999984"),
    ("motd", "A Minecraft Server"),
    ("network-compression-threshold", "256"),
    ("online-mode", "true"),
    ("op-permission-level", "4"),
    ("pause-when-empty-seconds", "-1"),
    ("player-idle-timeout", "0"),
    ("prevent-proxy-connections", "false"),
    ("query.port", "25565"),
    ("rate-limit", "0"),
    ("require-resource-pack", "false"),
    ("resource-pack", ""),
    ("resource-pack-id", ""),
    ("resource-pack-prompt", ""),
    ("resource-pack-sha1", ""),
    ("rcon.password", ""),
    ("rcon.port", "25575"),
    ("region-file-compression", "deflate"),
    ("server-ip", ""),
    ("server-port", "25565"),
    ("simulation-distance", "10"),
    ("spawn-protection", "16"),
    ("status-contact-details", ""),
    ("status-heartbeat-interval", "0"),
    ("sync-chunk-writes", "true"),
    ("text-filtering-config", ""),
    ("text-filtering-version", "0"),
    ("use-native-transport", "true"),
    ("view-distance", "10"),
    ("white-list", "false"),
];

/// The management server secret: 40 alphanumeric characters from the OS random source,
/// generated when the key is absent, as vanilla generates it.
fn management_secret() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut secret = String::with_capacity(40);
    while secret.len() < 40 {
        let mut bytes = [0u8; 40];
        let _ = getrandom::fill(&mut bytes);
        for b in bytes {
            if b < 248 {
                secret.push(ALPHABET[usize::from(b % 62)] as char);
            }
        }
    }
    secret.truncate(40);
    secret
}

/// The `generator-settings` value: empty when absent, else the JSON text, which must be a
/// JSON object (vanilla parses it as one when the properties are read).
fn read_generator_settings(props: &Properties) -> Result<String, ConfigError> {
    let text = props
        .get("generator-settings")
        .map_or_else(String::new, str::to_owned);
    if !text.is_empty()
        && !matches!(
            serde_json::from_str::<serde_json::Value>(&text),
            Ok(serde_json::Value::Object(_))
        )
    {
        return Err(ConfigError::InvalidValue {
            key: "generator-settings".to_owned(),
            value: text,
        });
    }
    Ok(text)
}

/// Java's `UUID.nameUUIDFromBytes`: an MD5 digest with the version (3) and variant bits set.
fn name_uuid(bytes: &[u8]) -> uuid::Uuid {
    let mut digest = md5::Md5::digest(bytes).to_vec();
    digest[6] = (digest[6] & 0x0f) | 0x30;
    digest[8] = (digest[8] & 0x3f) | 0x80;
    let mut raw = [0u8; 16];
    raw.copy_from_slice(&digest);
    uuid::Uuid::from_bytes(raw)
}

/// Builds the server pack info from the raw properties, with vanilla's warnings and rules:
/// no URL means no pack; the legacy `resource-pack-hash` is used only when
/// `resource-pack-sha1` is empty (with a deprecation warning either way); an id that does not
/// parse drops the pack.
fn read_resource_pack(props: &Properties) -> Option<ResourcePackInfo> {
    let raw = |key: &str| props.get(key).unwrap_or_default();
    let url = raw("resource-pack");
    if url.is_empty() {
        return None;
    }
    let sha1 = raw("resource-pack-sha1");
    let legacy = raw("resource-pack-hash");
    let hash = if !sha1.is_empty() {
        if !legacy.is_empty() {
            warn!(
                "resource-pack-hash is deprecated and found along side resource-pack-sha1. \
                 resource-pack-hash will be ignored."
            );
        }
        sha1.to_owned()
    } else if !legacy.is_empty() {
        warn!("resource-pack-hash is deprecated. Please use resource-pack-sha1 instead.");
        legacy.to_owned()
    } else {
        String::new()
    };
    let is_sha1 = hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit());
    if hash.is_empty() {
        warn!(
            "You specified a resource pack without providing a sha1 hash. Pack will be \
             updated on the client only if you change the name of the pack."
        );
    } else if !is_sha1 {
        warn!("Invalid sha1 for resource-pack-sha1");
    }
    let id_raw = raw("resource-pack-id");
    let id = if id_raw.is_empty() {
        let id = name_uuid(url.as_bytes());
        warn!("resource-pack-id missing, using default of {id}");
        id
    } else if let Ok(id) = uuid::Uuid::parse_str(id_raw) {
        id
    } else {
        warn!("Failed to parse '{id_raw}' into UUID");
        return None;
    };
    Some(ResourcePackInfo {
        id,
        url: url.to_owned(),
        hash,
        required: props
            .get("require-resource-pack")
            .is_some_and(|v| v.eq_ignore_ascii_case("true")),
        prompt: raw("resource-pack-prompt").to_owned(),
    })
}

/// The Plank-only pregeneration radius: strict (it is not a vanilla key), so an
/// unparsable or out-of-range value is a configuration error.
fn read_pregen_radius(props: &Properties) -> Result<Option<u32>, ConfigError> {
    match props.get(PREGEN_RADIUS_KEY) {
        None => Ok(None),
        Some(value) => value
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|radius| *radius <= MAX_PREGEN_RADIUS)
            .map(Some)
            .ok_or_else(|| ConfigError::InvalidValue {
                key: PREGEN_RADIUS_KEY.to_owned(),
                value: value.to_owned(),
            }),
    }
}

/// `gamemode` by `dispatchNumberOrString`: a number is read by id (out of range falls to
/// survival, as its `byId` map does), anything else by lowercase name, unknown names fall
/// back to survival.
fn parse_game_mode(raw: &str) -> GameMode {
    match raw.trim().parse::<i32>() {
        Ok(id) => GameMode::from_id(u8::try_from(id).unwrap_or(0xff)).unwrap_or(GameMode::Survival),
        Err(_) => GameMode::from_name(raw.trim()).unwrap_or(GameMode::Survival),
    }
}

/// `difficulty` by `dispatchNumberOrString`: a number wraps by id modulo 4, anything else
/// by lowercase name, unknown names fall back to easy.
fn parse_difficulty(raw: &str) -> Difficulty {
    match raw.trim().parse::<i32>() {
        Ok(id) => Difficulty::from_id(u8::try_from(id.rem_euclid(4)).unwrap_or(0))
            .unwrap_or(Difficulty::Easy),
        Err(_) => Difficulty::from_name(raw.trim()).unwrap_or(Difficulty::Easy),
    }
}

impl ServerProperties {
    /// The `level-name` a start would read from `path`, without creating or changing the
    /// file; `None` when it cannot be read.
    pub fn stored_level_name(path: &Path) -> Option<String> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return None,
        };
        let bytes = bytes.strip_prefix(BYTE_ORDER_MARK).unwrap_or(&bytes);
        let text = std::str::from_utf8(bytes).map_or_else(
            |_| bytes.iter().map(|&b| char::from(b)).collect(),
            str::to_owned,
        );
        // Only this key: the other readers warn, and the load of the file warns once.
        let props = Properties::parse(&text);
        Some(props.get("level-name").unwrap_or("world").to_owned())
    }

    /// Loads `path`, creating it with vanilla defaults if it does not exist, and adding any
    /// missing keys Plank knows about.
    pub fn load_or_create(path: &Path) -> Result<Self, ConfigError> {
        let io_err = |source| ConfigError::Io {
            path: path.display().to_string(),
            source,
        };
        // As the official server reads it: UTF-8, and a file that is not UTF-8 as
        // ISO-8859-1 (every byte is the character of its value). A byte order mark at the
        // start (old Windows editors) is skipped: it would become part of the first key.
        let mut rewrite = None;
        let mut props = match fs::read(path) {
            Ok(mut bytes) => {
                let marked = bytes.starts_with(BYTE_ORDER_MARK);
                if marked {
                    bytes.drain(..BYTE_ORDER_MARK.len());
                }
                let (text, latin1) = match String::from_utf8(bytes) {
                    Ok(text) => (text, false),
                    Err(e) => {
                        info!(
                            "Failed to load properties as UTF-8 from file {}, trying ISO_8859_1",
                            path.display()
                        );
                        (e.as_bytes().iter().map(|&b| char::from(b)).collect(), true)
                    }
                };
                let props = Properties::parse(&text);
                rewrite = (marked || latin1).then_some(text);
                props
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Properties::default(),
            Err(e) => return Err(io_err(e)),
        };
        let mut changed = false;
        if props.get("management-server-secret").is_none() {
            props.set("management-server-secret", &management_secret());
            changed = true;
        }
        for (key, raw_default) in DEFAULTS {
            if props.get(key).is_none() {
                // Defaults are written escaped; store them unescaped.
                props.set(
                    key,
                    Properties::parse(&format!("k={raw_default}"))
                        .get("k")
                        .unwrap_or_default(),
                );
                changed = true;
            }
        }
        // A read-only file is never replaced (a rename would go around its protection).
        let read_only = fs::metadata(path).is_ok_and(|m| m.permissions().readonly());
        if changed {
            if read_only {
                return Err(io_err(std::io::ErrorKind::PermissionDenied.into()));
            }
            writer::replace_file(path, &props.to_file_string()).map_err(io_err)?;
        } else if let Some(text) = rewrite {
            // Later single-key updates expect plain UTF-8 (the official server rewrites the
            // file in it at every start). The text itself stays, comments included.
            if read_only {
                warn!("Can not write to file {}, skipping", path.display());
            } else if let Err(e) = writer::replace_file(path, &text) {
                warn!("Can not write to file {}, skipping: {e}", path.display());
            }
        }
        Self::from_properties(&props)
    }

    /// Builds the typed view of parsed properties (missing keys use defaults).
    #[allow(clippy::too_many_lines, reason = "one parse per server.properties key")]
    pub fn from_properties(props: &Properties) -> Result<Self, ConfigError> {
        let get = |key: &str| -> String {
            props.get(key).map_or_else(
                || {
                    DEFAULTS
                        .iter()
                        .find(|(k, _)| *k == key)
                        .map_or_default(|(_, v)| v.replace("\\:", ":"))
                },
                str::to_owned,
            )
        };
        let invalid = |key: &str, value: &str| ConfigError::InvalidValue {
            key: key.to_owned(),
            value: value.to_owned(),
        };
        // Vanilla's lenient readers (`Settings.get`): booleans go through
        // `Boolean.valueOf` (case-insensitive "true", anything else false, never an
        // error) and numbers that do not parse fall back to the default. Paper wraps
        // these readers and throws only on exceptions, which they do not raise. The
        // Plank-only pregen key stays strict below.
        let java_bool = |key: &str| get(key).eq_ignore_ascii_case("true");
        let connection_limit = |key: &str, default: u32| -> Result<u32, ConfigError> {
            match props.get(key) {
                None => Ok(default),
                Some(value) => value.trim().parse::<u32>().map_err(|_| invalid(key, value)),
            }
        };
        let max_connections = connection_limit(MAX_CONNECTIONS_KEY, DEFAULT_MAX_CONNECTIONS)?;
        let max_connections_per_ip =
            connection_limit(MAX_CONNECTIONS_PER_IP_KEY, DEFAULT_MAX_CONNECTIONS_PER_IP)?;
        let max_pending_connections =
            connection_limit(MAX_PENDING_CONNECTIONS_KEY, DEFAULT_MAX_PENDING_CONNECTIONS)?;
        let max_pending_connections_per_ip = connection_limit(
            MAX_PENDING_CONNECTIONS_PER_IP_KEY,
            DEFAULT_MAX_PENDING_CONNECTIONS_PER_IP,
        )?;
        let num = |key: &str| -> i64 {
            let fallback = DEFAULTS
                .iter()
                .find(|(k, _)| *k == key)
                .map_or(0, |(_, v)| {
                    v.replace("\\:", ":").trim().parse().unwrap_or(0)
                });
            get(key).trim().parse::<i64>().unwrap_or(fallback)
        };
        // A port keeps the strict range check: vanilla stores any int and then fails to
        // bind, so refusing an out-of-range port at load matches the outcome.
        let port = |key: &str| -> Result<u16, ConfigError> {
            let value = num(key);
            u16::try_from(value).map_err(|_| invalid(key, &value.to_string()))
        };
        let i32_key = |key: &str, fallback: i32| -> i32 {
            i32::try_from(num(key).clamp(i64::from(i32::MIN), i64::from(i32::MAX)))
                .unwrap_or(fallback)
        };
        let pregen_radius = read_pregen_radius(props)?;
        // `PermissionLevel.byId` clamps out-of-range levels; an unparsable level falls
        // back to the key's default (the deserializer returns null, like the numbers).
        let permission_level =
            |key: &str| -> u8 { u8::try_from(num(key).clamp(0, 4)).unwrap_or(4) };
        let game_mode = parse_game_mode(&get("gamemode"));
        let difficulty = parse_difficulty(&get("difficulty"));
        let generator_settings = read_generator_settings(props)?;
        Ok(Self {
            server_ip: get("server-ip"),
            server_port: port("server-port")?,
            motd: get("motd"),
            max_players: u32::try_from(num("max-players").max(0)).unwrap_or(u32::MAX),
            online_mode: java_bool("online-mode"),
            prevent_proxy_connections: java_bool("prevent-proxy-connections"),
            enforce_secure_profile: java_bool("enforce-secure-profile"),
            accepts_transfers: java_bool("accepts-transfers"),
            view_distance: u8::try_from(num("view-distance").clamp(0, 255)).unwrap_or(255),
            simulation_distance: u8::try_from(num("simulation-distance").clamp(0, 255))
                .unwrap_or(255),
            force_gamemode: java_bool("force-gamemode"),
            game_mode,
            difficulty,
            hardcore: java_bool("hardcore"),
            level_name: get("level-name"),
            level_seed: get("level-seed"),
            level_type: get("level-type"),
            generator_settings,
            generate_structures: java_bool("generate-structures"),
            network_compression_threshold: i32_key("network-compression-threshold", 256),
            region_file_compression: get("region-file-compression"),
            allow_flight: java_bool("allow-flight"),
            sync_chunk_writes: java_bool("sync-chunk-writes"),
            white_list: java_bool(WHITE_LIST_KEY),
            enforce_whitelist: java_bool("enforce-whitelist"),
            op_permission_level: permission_level("op-permission-level"),
            function_permission_level: permission_level("function-permission-level"),
            broadcast_console_to_ops: java_bool("broadcast-console-to-ops"),
            broadcast_rcon_to_ops: java_bool("broadcast-rcon-to-ops"),
            enable_rcon: java_bool("enable-rcon"),
            rcon_port: port("rcon.port")?,
            rcon_password: get("rcon.password"),
            // Paper reads the raw value: only an absent key falls back to `server-ip`.
            rcon_ip: props
                .get("rcon.ip")
                .map_or_else(|| get("server-ip"), str::to_owned),
            spawn_protection: i32_key("spawn-protection", 16),
            player_idle_timeout: i32_key("player-idle-timeout", 0),
            max_chained_neighbor_updates: i32_key("max-chained-neighbor-updates", 1_000_000),
            max_world_size: num("max-world-size").clamp(1, 29_999_984) as i32,
            log_ips: java_bool("log-ips"),
            max_tick_time: num("max-tick-time"),
            enable_status: java_bool("enable-status"),
            pause_when_empty_seconds: i32_key("pause-when-empty-seconds", -1),
            entity_broadcast_range_percentage: num("entity-broadcast-range-percentage")
                .clamp(10, 1000) as i32,
            command_spam_threshold_seconds: i32_key("command-spam-threshold-seconds", 10),
            chat_spam_threshold_seconds: i32_key("chat-spam-threshold-seconds", 10),
            bug_report_link: get("bug-report-link"),
            pregen_radius,
            allow_nether: props
                .get(ALLOW_NETHER_KEY)
                .is_none_or(|value| value == "true"),
            allowed_connection_ids: get("allowed-connection-ids"),
            status_contact_details: get("status-contact-details"),
            hide_online_players: java_bool("hide-online-players"),
            max_connections,
            max_connections_per_ip,
            max_pending_connections,
            max_pending_connections_per_ip,
            resource_pack: read_resource_pack(props),
        })
    }

    /// The world seed: a number, the Java `String.hashCode` of non-numeric text, or `random`
    /// when empty.
    pub fn seed(&self, random: impl FnOnce() -> i64) -> i64 {
        let text = self.level_seed.trim();
        if text.is_empty() {
            return random();
        }
        text.parse::<i64>()
            .unwrap_or_else(|_| i64::from(java_string_hash(text)))
    }
}

/// Java's `String.hashCode` (over UTF-16 code units).
pub fn java_string_hash(text: &str) -> i32 {
    text.encode_utf16().fold(0i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(i32::from(unit))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_name_is_read_without_touching_the_file() {
        let dir = TempDir::new("levelname");
        let path = dir.0.join("server.properties");
        let read = || ServerProperties::stored_level_name(&path);
        assert_eq!(read().as_deref(), Some("world"));
        assert!(!path.exists());
        for (bytes, name) in [
            (b"motd=x\n".as_slice(), "world"),
            (b"\xef\xbb\xbflevel-name=maps\n", "maps"),
            // ISO-8859-1, as the start reads a file that is not UTF-8.
            (b"level-name=m\xfcnze\n", "m\u{fc}nze"),
        ] {
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(read().as_deref(), Some(name));
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn defaults_match_vanilla() {
        let props = ServerProperties::from_properties(&Properties::default()).unwrap();
        assert_eq!(props.server_port, 25565);
        assert_eq!(props.motd, "A Minecraft Server");
        assert_eq!(props.max_players, 20);
        assert!(props.online_mode);
        assert_eq!(props.view_distance, 10);
        assert_eq!(props.level_type, "minecraft:normal");
        assert_eq!(props.network_compression_threshold, 256);
        assert_eq!(props.difficulty, Difficulty::Easy);
        assert_eq!(props.region_file_compression, "deflate");
        assert!(props.sync_chunk_writes);
        assert_eq!(props.pregen_radius, None);
        assert!(!props.allow_flight);
        assert!(!props.prevent_proxy_connections);
        assert!(!props.accepts_transfers);
        assert_eq!(props.spawn_protection, 16);
        assert_eq!(props.max_chained_neighbor_updates, 1_000_000);
        assert_eq!(props.max_world_size, 29_999_984);
        assert!(props.log_ips);
        assert!(
            !ServerProperties::from_properties(&Properties::parse("log-ips=false\n"))
                .unwrap()
                .log_ips
        );
        assert!(props.allowed_connection_ids.is_empty());
    }

    #[test]
    fn connection_caps_are_read_but_never_written() {
        let parse = |text: &str| ServerProperties::from_properties(&Properties::parse(text));
        let defaults = parse("").unwrap();
        assert_eq!(defaults.max_connections, DEFAULT_MAX_CONNECTIONS);
        assert_eq!(
            defaults.max_connections_per_ip,
            DEFAULT_MAX_CONNECTIONS_PER_IP
        );
        let set = parse("plank-max-connections=0\nplank-max-connections-per-ip=7\n").unwrap();
        assert_eq!(set.max_connections, 0, "zero disables the cap");
        assert_eq!(set.max_connections_per_ip, 7);
        assert_eq!(
            (
                defaults.max_pending_connections,
                defaults.max_pending_connections_per_ip
            ),
            (512, 32)
        );
        let pending =
            parse("plank-max-pending-connections=0\nplank-max-pending-connections-per-ip=5\n")
                .unwrap();
        assert_eq!(
            (
                pending.max_pending_connections,
                pending.max_pending_connections_per_ip
            ),
            (0, 5)
        );
        assert!(parse("plank-max-connections=many\n").is_err());
        assert!(parse("plank-max-connections-per-ip=-1\n").is_err());

        let dir = TempDir::new("conncaps");
        let path = dir.0.join("server.properties");
        ServerProperties::load_or_create(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("plank-max-connections"), "{text}");

        fs::write(&path, format!("{text}plank-max-connections=9\n")).unwrap();
        let props = ServerProperties::load_or_create(&path).unwrap();
        assert_eq!(props.max_connections, 9);
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("plank-max-connections=").count(), 1, "{text}");
    }

    /// A file that is not UTF-8 is read as ISO-8859-1, and what is written back is the
    /// same text in UTF-8, with or without keys to add.
    #[test]
    fn a_latin1_file_is_read_and_keeps_its_text() {
        let dir = TempDir::new("latin1");
        let path = dir.0.join("server.properties");
        ServerProperties::load_or_create(&path).unwrap();
        let complete = fs::read_to_string(&path).unwrap();
        for complete_file in [true, false] {
            let mut bytes = b"# caf\xe9\nmotd=\xa7aOl\xe9\n".to_vec();
            if complete_file {
                let rest = complete.lines().filter(|l| !l.starts_with("motd="));
                for line in rest {
                    bytes.extend_from_slice(line.as_bytes());
                    bytes.push(b'\n');
                }
            }
            fs::write(&path, &bytes).unwrap();
            let props = ServerProperties::load_or_create(&path).unwrap();
            assert_eq!(props.motd, "\u{a7}aOl\u{e9}");
            let text = fs::read_to_string(&path).expect("written back in UTF-8");
            assert!(text.contains("motd=\u{a7}aOl\u{e9}\n"), "{text}");
            assert_eq!(text.contains("# caf\u{e9}\n"), complete_file, "{text}");
        }
    }

    /// A byte order mark is not part of the first key: a whitelist turned on by the first
    /// line stays on, and another first key is read.
    #[test]
    fn a_byte_order_mark_is_not_part_of_the_first_key() {
        let dir = TempDir::new("mark");
        let path = dir.0.join("server.properties");
        for text in ["white-list=true\n", "motd=Marked\nwhite-list=true\n"] {
            fs::write(&path, format!("\u{feff}{text}")).unwrap();
            let props = ServerProperties::load_or_create(&path).unwrap();
            assert!(props.white_list, "{text}");
            assert_eq!(props.motd == "Marked", text.starts_with("motd"), "{text}");
            // The same again for the completed file, and for one that only loses the mark.
            let complete = fs::read_to_string(&path).unwrap();
            assert!(!complete.contains('\u{feff}'), "{complete}");
            fs::write(&path, format!("\u{feff}{complete}")).unwrap();
            assert!(ServerProperties::load_or_create(&path).unwrap().white_list);
            assert_eq!(fs::read_to_string(&path).unwrap(), complete);
        }
    }

    /// Windows refuses to open a folder for writing with the error of a folder that takes no
    /// new file, so the file itself is written, and the start goes on.
    #[cfg(windows)]
    #[test]
    fn a_folder_in_the_way_of_the_temporary_file_is_written_around() {
        let dir = TempDir::new("around");
        let path = dir.0.join("server.properties");
        fs::create_dir(dir.0.join("server.properties.tmp")).unwrap();
        fs::write(&path, "white-list=true\n").unwrap();
        assert!(ServerProperties::load_or_create(&path).unwrap().white_list);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("white-list=true"), "{text}");
        assert!(text.contains("server-port="), "{text}");
    }

    /// The file is replaced, never written in place: when the new text cannot be written, the
    /// old one is still whole. On Windows a folder in the way does not make the write fail.
    #[cfg(unix)]
    #[test]
    fn a_failed_write_leaves_the_file_as_it_was() {
        let dir = TempDir::new("replace");
        let path = dir.0.join("server.properties");
        // A folder where the temporary file goes.
        fs::create_dir(dir.0.join("server.properties.tmp")).unwrap();
        // Keys to add: the start fails. Not UTF-8 with nothing to add: it goes on.
        fs::write(&path, "white-list=true\n").unwrap();
        assert!(ServerProperties::load_or_create(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"white-list=true\n");

        fs::remove_dir(dir.0.join("server.properties.tmp")).unwrap();
        ServerProperties::load_or_create(&path).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        bytes.extend_from_slice(b"# caf\xe9\n");
        fs::write(&path, &bytes).unwrap();
        fs::create_dir(dir.0.join("server.properties.tmp")).unwrap();
        assert!(ServerProperties::load_or_create(&path).unwrap().white_list);
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn generator_settings_are_read_raw_and_must_be_a_json_object() {
        let parse = |text: &str| ServerProperties::from_properties(&Properties::parse(text));
        assert_eq!(parse("").unwrap().generator_settings, "");
        assert_eq!(
            parse("generator-settings=\n").unwrap().generator_settings,
            ""
        );
        let json = r#"{"layers":[{"block":"minecraft:stone","height":1}]}"#;
        assert_eq!(
            parse(&format!("generator-settings={json}\n"))
                .unwrap()
                .generator_settings,
            json
        );
        // Vanilla parses the value as a JSON object when the properties are read: text that
        // is not JSON, or JSON that is not an object, stops the start (Paper wraps the
        // failing reader as an invalidly configured property).
        assert!(parse("generator-settings=not json\n").is_err());
        assert!(parse("generator-settings=[]\n").is_err());
        assert!(parse("generator-settings=5\n").is_err());
        // A fresh file carries the normalized empty object, as vanilla writes it.
        let dir = TempDir::new("gensettings");
        let path = dir.0.join("server.properties");
        ServerProperties::load_or_create(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.lines().any(|l| l == "generator-settings={}"), "{text}");
    }

    #[test]
    fn hide_online_players_defaults_off_and_is_read() {
        let parsed = ServerProperties::from_properties(&Properties::default()).unwrap();
        assert!(!parsed.hide_online_players);
        let mut props = Properties::default();
        props.set("hide-online-players", "true");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        assert!(parsed.hide_online_players);
    }

    #[test]
    fn allowed_connection_ids_are_a_comma_list() {
        let mut props = Properties::default();
        props.set("allowed-connection-ids", "abc,def,,ghi");
        props.set("status-contact-details", "admin@example.org");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        assert_eq!(parsed.allowed_connection_ids, "abc,def,,ghi");
        assert_eq!(parsed.status_contact_details, "admin@example.org");
    }

    #[test]
    fn spam_thresholds_are_read_and_written_with_vanilla_defaults() {
        let parse = |text: &str| ServerProperties::from_properties(&Properties::parse(text));
        let props =
            parse("command-spam-threshold-seconds=30\nchat-spam-threshold-seconds=5\n").unwrap();
        assert_eq!(props.command_spam_threshold_seconds, 30);
        assert_eq!(props.chat_spam_threshold_seconds, 5);
        // An unparsable number falls back to the default, as the official settings
        // number reader does.
        assert_eq!(
            parse("chat-spam-threshold-seconds=soon\n")
                .unwrap()
                .chat_spam_threshold_seconds,
            10
        );

        let defaults = ServerProperties::from_properties(&Properties::default()).unwrap();
        assert_eq!(defaults.command_spam_threshold_seconds, 10);
        assert_eq!(defaults.chat_spam_threshold_seconds, 10);

        let dir = TempDir::new("spam");
        let path = dir.0.join("server.properties");
        ServerProperties::load_or_create(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.lines().any(|l| l == "chat-spam-threshold-seconds=10"),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|l| l == "command-spam-threshold-seconds=10"),
            "{text}"
        );
    }

    #[test]
    fn interaction_keys_are_read_and_written_with_vanilla_defaults() {
        let parse = |text: &str| ServerProperties::from_properties(&Properties::parse(text));
        let props = parse("spawn-protection=0\nmax-chained-neighbor-updates=-1\n").unwrap();
        assert_eq!(props.spawn_protection, 0);
        assert_eq!(props.max_chained_neighbor_updates, -1);
        assert_eq!(parse("spawn-protection= 4\n").unwrap().spawn_protection, 4);
        // Unparsable numbers fall back to the defaults, as vanilla's readers do.
        assert_eq!(
            parse("spawn-protection=far\n").unwrap().spawn_protection,
            16
        );
        assert_eq!(
            parse("max-chained-neighbor-updates=lots\n")
                .unwrap()
                .max_chained_neighbor_updates,
            1_000_000
        );

        let dir = TempDir::new("interaction");
        let path = dir.0.join("server.properties");
        let props = ServerProperties::load_or_create(&path).unwrap();
        assert_eq!(props.spawn_protection, 16);
        assert_eq!(props.max_chained_neighbor_updates, 1_000_000);
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines.contains(&"spawn-protection=16"), "{text}");
        assert!(
            lines.contains(&"max-chained-neighbor-updates=1000000"),
            "{text}"
        );
    }

    #[test]
    fn force_gamemode_is_read_and_written_with_the_vanilla_default() {
        let parse = |text: &str| ServerProperties::from_properties(&Properties::parse(text));
        assert!(parse("force-gamemode=true\n").unwrap().force_gamemode);
        assert!(!parse("force-gamemode=false\n").unwrap().force_gamemode);
        assert!(!parse("gamemode=creative\n").unwrap().force_gamemode);
        assert!(!parse("force-gamemode=yes\n").unwrap().force_gamemode);

        let dir = TempDir::new("forcegamemode");
        let path = dir.0.join("server.properties");
        let props = ServerProperties::load_or_create(&path).unwrap();
        assert!(!props.force_gamemode);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.lines().any(|l| l == "force-gamemode=false"), "{text}");
    }

    #[test]
    fn allow_flight_is_read_and_written_with_the_vanilla_default() {
        let parse = |text: &str| ServerProperties::from_properties(&Properties::parse(text));
        assert!(parse("allow-flight=true\n").unwrap().allow_flight);
        assert!(!parse("allow-flight=false\n").unwrap().allow_flight);
        // `Boolean.valueOf`: anything but case-insensitive "true" is false.
        assert!(!parse("allow-flight=yes\n").unwrap().allow_flight);

        let dir = TempDir::new("flight");
        let path = dir.0.join("server.properties");
        let props = ServerProperties::load_or_create(&path).unwrap();
        assert!(!props.allow_flight);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.lines().any(|l| l == "allow-flight=false"), "{text}");

        fs::write(
            &path,
            text.replace("allow-flight=false", "allow-flight=true"),
        )
        .unwrap();
        assert!(
            ServerProperties::load_or_create(&path)
                .unwrap()
                .allow_flight
        );
    }

    /// `allow-nether`: on when absent, on only for exactly `true` (Paper's migration), and
    /// never added to a file.
    #[test]
    fn allow_nether_is_read_like_paper_and_never_written() {
        let parse = |text: &str| ServerProperties::from_properties(&Properties::parse(text));
        assert!(parse("").unwrap().allow_nether);
        assert!(parse("allow-nether=true\n").unwrap().allow_nether);
        assert!(!parse("allow-nether=false\n").unwrap().allow_nether);
        assert!(!parse("allow-nether=TRUE\n").unwrap().allow_nether);
        assert!(!parse("allow-nether=yes\n").unwrap().allow_nether);

        let dir = TempDir::new("nether");
        let path = dir.0.join("server.properties");
        assert!(
            ServerProperties::load_or_create(&path)
                .unwrap()
                .allow_nether
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains(ALLOW_NETHER_KEY), "{text}");
        fs::write(&path, format!("{text}allow-nether=false\n")).unwrap();
        assert!(
            !ServerProperties::load_or_create(&path)
                .unwrap()
                .allow_nether
        );
    }

    /// A fresh directory under the system temp dir, removed on drop.
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir()
                .join(format!("plank-config-{tag}-{}-{nanos}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn new_file_gets_the_storage_defaults_but_no_plank_keys() {
        let dir = TempDir::new("new");
        let path = dir.0.join("server.properties");
        let props = ServerProperties::load_or_create(&path).unwrap();
        assert_eq!(props.region_file_compression, "deflate");
        assert!(props.sync_chunk_writes);
        assert_eq!(props.pregen_radius, None);

        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines.contains(&"region-file-compression=deflate"), "{text}");
        assert!(lines.contains(&"sync-chunk-writes=true"), "{text}");
        assert!(lines.contains(&"prevent-proxy-connections=false"), "{text}");
        assert!(lines.contains(&"accepts-transfers=false"), "{text}");
        assert!(!text.contains("plank-"), "{text}");
    }

    #[test]
    fn transfer_keys_parse_like_vanilla_booleans() {
        let parse = |text: &str| ServerProperties::from_properties(&Properties::parse(text));
        for (text, expected) in [
            (
                "prevent-proxy-connections=true\naccepts-transfers=true\n",
                (true, true),
            ),
            (
                "prevent-proxy-connections=TRUE\naccepts-transfers=TrUe\n",
                (true, true),
            ),
            // `Boolean.valueOf`: any other text is false, never a configuration error.
            (
                "prevent-proxy-connections=yes\naccepts-transfers=garbage\n",
                (false, false),
            ),
            (
                "prevent-proxy-connections=false\naccepts-transfers=false\n",
                (false, false),
            ),
            ("", (false, false)),
        ] {
            let props = parse(text).unwrap();
            assert_eq!(
                (props.prevent_proxy_connections, props.accepts_transfers),
                expected,
                "{text:?}"
            );
        }
    }

    #[test]
    fn pregen_radius_is_read_but_never_written() {
        let dir = TempDir::new("pregen");
        let path = dir.0.join("server.properties");
        // A file missing other keys, so `load_or_create` rewrites it.
        fs::write(
            &path,
            "plank-pregen-radius=4
region-file-compression=lz4
",
        )
        .unwrap();
        let props = ServerProperties::load_or_create(&path).unwrap();
        assert_eq!(props.pregen_radius, Some(4));
        assert_eq!(props.region_file_compression, "lz4");

        // The rewrite keeps the operator's line (unknown keys survive) but never adds one.
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("plank-pregen-radius").count(), 1, "{text}");
        assert!(text.contains("region-file-compression=lz4"), "{text}");
        assert!(text.contains("sync-chunk-writes=true"), "{text}");

        // Removing the key leaves it absent after another load.
        fs::write(
            &path,
            text.replace(
                "plank-pregen-radius=4
",
                "",
            ),
        )
        .unwrap();
        let props = ServerProperties::load_or_create(&path).unwrap();
        assert_eq!(props.pregen_radius, None);
        assert!(!fs::read_to_string(&path).unwrap().contains("plank-"));
    }

    #[test]
    fn storage_keys_parse_like_vanilla() {
        let parse = |text: &str| ServerProperties::from_properties(&Properties::parse(text));
        assert_eq!(
            parse(
                "plank-pregen-radius=0
"
            )
            .unwrap()
            .pregen_radius,
            Some(0)
        );
        assert_eq!(
            parse(
                "plank-pregen-radius= 32
"
            )
            .unwrap()
            .pregen_radius,
            Some(32)
        );
        assert!(
            parse(
                "plank-pregen-radius=-1
"
            )
            .is_err()
        );
        assert!(
            parse(
                "plank-pregen-radius=far
"
            )
            .is_err()
        );
        assert_eq!(
            parse(
                "plank-pregen-radius=1875000
"
            )
            .unwrap()
            .pregen_radius,
            Some(MAX_PREGEN_RADIUS)
        );
        assert!(
            parse(
                "plank-pregen-radius=1875001
"
            )
            .is_err(),
            "past the world's edge"
        );
        // An unknown algorithm is not an error here: storage warns and uses deflate (R6).
        assert_eq!(
            parse(
                "region-file-compression=zstd
"
            )
            .unwrap()
            .region_file_compression,
            "zstd"
        );
        // `Boolean.valueOf`: case-insensitive "true", anything else false, never an error.
        assert!(
            parse(
                "sync-chunk-writes=TRUE
"
            )
            .unwrap()
            .sync_chunk_writes
        );
        assert!(
            !parse(
                "sync-chunk-writes=false
"
            )
            .unwrap()
            .sync_chunk_writes
        );
        assert!(
            !parse(
                "sync-chunk-writes=yes
"
            )
            .unwrap()
            .sync_chunk_writes
        );
    }

    #[test]
    fn admin_and_rcon_keys_have_vanilla_defaults() {
        let props = ServerProperties::from_properties(&Properties::default()).unwrap();
        // Vanilla's default is true; see the crate docs.
        assert!(!props.white_list);
        assert!(!props.enforce_whitelist);
        assert_eq!(props.op_permission_level, 4);
        assert_eq!(props.function_permission_level, 2);
        assert!(props.broadcast_console_to_ops);
        assert!(props.broadcast_rcon_to_ops);
        assert!(!props.enable_rcon);
        assert_eq!(props.rcon_port, 25575);
        assert_eq!(props.rcon_password, "");

        let parse = |text: &str| ServerProperties::from_properties(&Properties::parse(text));
        let props = parse(
            "op-permission-level=9\nfunction-permission-level=-1\nenable-rcon=true\n\
             rcon.port=25576\nrcon.password=secret\nwhite-list=false\n",
        )
        .unwrap();
        assert_eq!(
            props.op_permission_level, 4,
            "clamped like PermissionLevel.byId"
        );
        assert_eq!(props.function_permission_level, 0);
        assert!(props.enable_rcon);
        assert_eq!(props.rcon_port, 25576);
        assert_eq!(props.rcon_password, "secret");
        assert!(!props.white_list);
        assert_eq!(
            parse("op-permission-level=owner\n")
                .unwrap()
                .op_permission_level,
            4,
            "an unparsable level falls back to the default"
        );
        assert!(!parse("white-list=yes\n").unwrap().white_list);
    }

    #[test]
    fn rcon_ip_falls_back_to_server_ip_only_when_absent() {
        let parse =
            |text: &str| ServerProperties::from_properties(&Properties::parse(text)).unwrap();
        // Neither key: all interfaces (an empty address).
        assert_eq!(parse("").rcon_ip, "");
        // Only `server-ip`: RCON follows it, as before Paper's key existed.
        assert_eq!(parse("server-ip=127.0.0.1\n").rcon_ip, "127.0.0.1");
        // `rcon.ip` wins over `server-ip`.
        assert_eq!(
            parse("server-ip=127.0.0.1\nrcon.ip=192.0.2.7\n").rcon_ip,
            "192.0.2.7"
        );
        // A present but empty `rcon.ip` is all interfaces, not `server-ip` (Paper reads the
        // raw value: only an absent key falls back).
        assert_eq!(parse("server-ip=127.0.0.1\nrcon.ip=\n").rcon_ip, "");
        // A fresh properties file does not gain the key: it is read, never written.
        let dir = TempDir::new("rconip");
        let path = dir.0.join("server.properties");
        ServerProperties::load_or_create(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("rcon.ip"), "{text}");
    }

    #[test]
    fn white_list_is_off_unless_the_file_turns_it_on() {
        let dir = TempDir::new("whitelist");
        let path = dir.0.join("server.properties");
        assert!(!ServerProperties::load_or_create(&path).unwrap().white_list);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.lines().any(|l| l == "white-list=false"), "{text}");
        assert!(text.lines().any(|l| l == "rcon.port=25575"), "{text}");
        assert!(text.lines().any(|l| l == "op-permission-level=4"), "{text}");

        // An existing file without the key is completed with `false`.
        fs::write(&path, "motd=Old server\n").unwrap();
        assert!(!ServerProperties::load_or_create(&path).unwrap().white_list);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.lines().any(|l| l == "white-list=false"), "{text}");
        assert!(text.contains("motd=Old server"), "{text}");

        // An existing value is kept.
        for (value, on) in [("true", true), ("false", false)] {
            fs::write(&path, format!("white-list={value}\n")).unwrap();
            let props = ServerProperties::load_or_create(&path).unwrap();
            assert_eq!(props.white_list, on);
            let text = fs::read_to_string(&path).unwrap();
            assert!(
                text.lines().any(|l| l == format!("white-list={value}")),
                "{text}"
            );
        }
    }

    #[test]
    fn resource_pack_keys_build_the_pack_info() {
        let parse =
            |text: &str| ServerProperties::from_properties(&Properties::parse(text)).unwrap();
        // No URL: no pack, whatever the other keys say.
        assert!(parse("").resource_pack.is_none());
        assert!(
            parse("resource-pack-id=not-a-uuid\n")
                .resource_pack
                .is_none()
        );
        // Full set.
        let props = parse(
            "resource-pack=https://example.com/pack.zip\n\
             resource-pack-sha1=0123456789abcdef0123456789abcdef01234567\n\
             resource-pack-id=123e4567-e89b-12d3-a456-426614174000\n\
             require-resource-pack=true\n\
             resource-pack-prompt={\"text\":\"hi\"}\n",
        );
        let pack = props.resource_pack.expect("pack");
        assert_eq!(pack.url, "https://example.com/pack.zip");
        assert_eq!(pack.hash, "0123456789abcdef0123456789abcdef01234567");
        assert_eq!(pack.id.to_string(), "123e4567-e89b-12d3-a456-426614174000");
        assert!(pack.required);
        assert_eq!(pack.prompt, "{\"text\":\"hi\"}");
        // Missing id: the name-based UUID of the URL (Java `nameUUIDFromBytes`).
        let props = parse("resource-pack=test\n");
        let pack = props.resource_pack.expect("pack");
        assert_eq!(pack.id.to_string(), "098f6bcd-4621-3373-8ade-4e832627b4f6");
        assert_eq!(pack.hash, "");
        assert!(!pack.required);
        assert_eq!(pack.prompt, "");
        // The legacy hash is used when the sha1 key is empty, and ignored beside it.
        let props = parse("resource-pack=test\nresource-pack-hash=legacyhash\n");
        assert_eq!(props.resource_pack.expect("pack").hash, "legacyhash");
        let props =
            parse("resource-pack=test\nresource-pack-sha1=abcdef\nresource-pack-hash=legacyhash\n");
        assert_eq!(props.resource_pack.expect("pack").hash, "abcdef");
        // An unparsable id drops the whole pack.
        let props = parse("resource-pack=test\nresource-pack-id=not-a-uuid\n");
        assert!(props.resource_pack.is_none());
        // A fresh file carries the keys with empty defaults.
        let dir = TempDir::new("resourcepack");
        let path = dir.0.join("server.properties");
        ServerProperties::load_or_create(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        for line in [
            "resource-pack=",
            "resource-pack-sha1=",
            "resource-pack-id=",
            "resource-pack-prompt=",
            "require-resource-pack=false",
        ] {
            assert!(text.lines().any(|l| l == line), "{line} in {text}");
        }
        assert!(!text.contains("resource-pack-hash"), "{text}");
    }

    #[test]
    fn lenient_values_parse_like_vanilla() {
        let parse =
            |text: &str| ServerProperties::from_properties(&Properties::parse(text)).unwrap();
        // Numeric gamemode and difficulty (`dispatchNumberOrString`): ids map like
        // `byId` (gamemode out-of-range falls to survival, difficulty wraps), names still
        // work, and unknown text falls back to the default.
        assert_eq!(parse("gamemode=1\n").game_mode, GameMode::Creative);
        assert_eq!(parse("gamemode=0\n").game_mode, GameMode::Survival);
        assert_eq!(parse("gamemode=5\n").game_mode, GameMode::Survival);
        assert_eq!(parse("gamemode=-1\n").game_mode, GameMode::Survival);
        assert_eq!(parse("gamemode=adventure\n").game_mode, GameMode::Adventure);
        assert_eq!(parse("gamemode=banana\n").game_mode, GameMode::Survival);
        assert_eq!(parse("difficulty=3\n").difficulty, Difficulty::Hard);
        assert_eq!(parse("difficulty=9\n").difficulty, Difficulty::Easy);
        assert_eq!(parse("difficulty=-1\n").difficulty, Difficulty::Hard);
        assert_eq!(parse("difficulty=banana\n").difficulty, Difficulty::Easy);
        // Booleans go through `Boolean.valueOf`: case-insensitive "true", else false.
        assert!(parse("online-mode=TRUE\n").online_mode);
        assert!(!parse("online-mode=yes\n").online_mode);
        assert!(parse("force-gamemode=True\n").force_gamemode);
        assert!(!parse("white-list=yes\n").white_list);
        // Empty or unparsable numbers fall back to the default instead of failing.
        assert_eq!(parse("server-port=\n").server_port, 25565);
        // A port outside the bindable range still refuses to start (vanilla fails to bind).
        assert!(
            ServerProperties::from_properties(&Properties::parse("server-port=99999\n")).is_err()
        );
        assert_eq!(parse("max-players=lots\n").max_players, 20);
        assert_eq!(parse("spawn-protection=\n").spawn_protection, 16);
        assert_eq!(parse("view-distance=300\n").view_distance, 255);
        assert_eq!(parse("view-distance=-2\n").view_distance, 0);
        assert_eq!(parse("op-permission-level=owner\n").op_permission_level, 4);
    }

    #[test]
    fn max_world_size_is_clamped_like_vanilla() {
        let parse =
            |text: &str| ServerProperties::from_properties(&Properties::parse(text)).unwrap();
        assert_eq!(parse("").max_world_size, 29_999_984);
        assert_eq!(parse("max-world-size=5000\n").max_world_size, 5000);
        assert_eq!(parse("max-world-size=0\n").max_world_size, 1);
        assert_eq!(parse("max-world-size=-5\n").max_world_size, 1);
        assert_eq!(
            parse("max-world-size=99999999\n").max_world_size,
            29_999_984
        );
        assert_eq!(parse("max-world-size=\n").max_world_size, 29_999_984);
        let dir = TempDir::new("maxworldsize");
        let path = dir.0.join("server.properties");
        ServerProperties::load_or_create(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.lines().any(|l| l == "max-world-size=29999984"),
            "{text}"
        );
    }

    #[test]
    fn max_tick_time_defaults_and_falls_back() {
        let parse =
            |text: &str| ServerProperties::from_properties(&Properties::parse(text)).unwrap();
        assert_eq!(parse("").max_tick_time, 60_000);
        assert_eq!(parse("max-tick-time=-1\n").max_tick_time, -1);
        assert_eq!(parse("max-tick-time=5000\n").max_tick_time, 5000);
        assert_eq!(parse("max-tick-time=\n").max_tick_time, 60_000);
        assert_eq!(parse("max-tick-time=soon\n").max_tick_time, 60_000);
    }

    #[test]
    fn full_default_file_has_every_vanilla_key() {
        let dir = TempDir::new("fulldefaults");
        let path = dir.0.join("server.properties");
        ServerProperties::load_or_create(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for line in [
            "accepts-transfers=false",
            "allow-flight=false",
            "allowed-connection-ids=",
            "broadcast-console-to-ops=true",
            "broadcast-rcon-to-ops=true",
            "bug-report-link=",
            "chat-spam-threshold-seconds=10",
            "command-spam-threshold-seconds=10",
            "difficulty=easy",
            "enable-code-of-conduct=false",
            "enable-jmx-monitoring=false",
            "enable-legacy-status=true",
            "enable-query=false",
            "enable-rcon=false",
            "enable-status=true",
            "enforce-secure-profile=true",
            "enforce-whitelist=false",
            "entity-broadcast-range-percentage=100",
            "force-gamemode=false",
            "function-permission-level=2",
            "gamemode=survival",
            "generate-structures=true",
            "generator-settings={}",
            "hardcore=false",
            "hide-online-players=false",
            "initial-disabled-packs=",
            "initial-enabled-packs=vanilla",
            "key-rotation-period-seconds=60",
            "level-name=world",
            "level-seed=",
            "level-type=minecraft\\:normal",
            "log-ips=true",
            "management-server-allowed-origins=",
            "management-server-enabled=false",
            "management-server-host=localhost",
            "management-server-port=0",
            "management-server-tls-enabled=true",
            "management-server-tls-keystore=",
            "management-server-tls-keystore-password=",
            "max-chained-neighbor-updates=1000000",
            "max-players=20",
            "max-tick-time=60000",
            "max-world-size=29999984",
            "motd=A Minecraft Server",
            "network-compression-threshold=256",
            "online-mode=true",
            "op-permission-level=4",
            "pause-when-empty-seconds=-1",
            "player-idle-timeout=0",
            "prevent-proxy-connections=false",
            "query.port=25565",
            "rate-limit=0",
            "rcon.password=",
            "rcon.port=25575",
            "region-file-compression=deflate",
            "require-resource-pack=false",
            "resource-pack=",
            "resource-pack-id=",
            "resource-pack-prompt=",
            "resource-pack-sha1=",
            "server-ip=",
            "server-port=25565",
            "simulation-distance=10",
            "spawn-protection=16",
            "status-contact-details=",
            "status-heartbeat-interval=0",
            "sync-chunk-writes=true",
            "text-filtering-config=",
            "text-filtering-version=0",
            "use-native-transport=true",
            "view-distance=10",
            "white-list=false",
        ] {
            assert!(lines.contains(&line), "fresh file has `{line}`:\n{text}");
        }
        // The management secret is generated (40 alphanumeric chars), like vanilla's.
        let secret = lines
            .iter()
            .find_map(|l| l.strip_prefix("management-server-secret="))
            .expect("secret line");
        assert_eq!(secret.len(), 40, "{secret}");
        assert!(
            secret.chars().all(|c| c.is_ascii_alphanumeric()),
            "{secret}"
        );
    }

    #[test]
    fn lower_keys_parse_with_vanilla_defaults() {
        let parse =
            |text: &str| ServerProperties::from_properties(&Properties::parse(text)).unwrap();
        // Paper's pause default is -1 (off); a vanilla file's 60 reads as 60.
        assert_eq!(parse("").pause_when_empty_seconds, -1);
        assert_eq!(
            parse("pause-when-empty-seconds=60\n").pause_when_empty_seconds,
            60
        );
        assert_eq!(
            parse("pause-when-empty-seconds=\n").pause_when_empty_seconds,
            -1
        );
        // Broadcast percentage clamps to 10..=1000 with the default on garbage.
        assert_eq!(parse("").entity_broadcast_range_percentage, 100);
        assert_eq!(
            parse("entity-broadcast-range-percentage=5\n").entity_broadcast_range_percentage,
            10
        );
        assert_eq!(
            parse("entity-broadcast-range-percentage=2000\n").entity_broadcast_range_percentage,
            1000
        );
        assert_eq!(
            parse("entity-broadcast-range-percentage=\n").entity_broadcast_range_percentage,
            100
        );
        assert_eq!(parse("").command_spam_threshold_seconds, 10);
        assert_eq!(
            parse("command-spam-threshold-seconds=3\n").command_spam_threshold_seconds,
            3
        );
        assert_eq!(parse("").chat_spam_threshold_seconds, 10);
        assert_eq!(
            parse("chat-spam-threshold-seconds=0\n").chat_spam_threshold_seconds,
            0
        );
        assert_eq!(parse("").bug_report_link, "");
        assert_eq!(
            parse("bug-report-link=https://example.com/bugs\n").bug_report_link,
            "https://example.com/bugs"
        );
    }

    #[test]
    fn reads_overrides_and_rejects_garbage() {
        let props = Properties::parse("online-mode=false\nmax-players=5\ngamemode=creative\n");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        assert!(!parsed.online_mode);
        assert_eq!(parsed.max_players, 5);
        assert_eq!(parsed.game_mode, GameMode::Creative);

        // Garbage numbers fall back to the defaults instead of refusing to start.
        let bad = Properties::parse("max-players=lots\n");
        assert_eq!(
            ServerProperties::from_properties(&bad).unwrap().max_players,
            20
        );
    }

    #[test]
    fn seeds_like_vanilla() {
        let mut props = ServerProperties::from_properties(&Properties::default()).unwrap();
        props.level_seed = "1234".into();
        assert_eq!(props.seed(|| 0), 1234);
        props.level_seed = "plank".into();
        // Computed with Java 17: "plank".hashCode() == 106748514
        assert_eq!(props.seed(|| 0), 106_748_514);
        props.level_seed = String::new();
        assert_eq!(props.seed(|| 42), 42);
    }

    #[test]
    fn runtime_updates_keep_the_other_keys() {
        use plank_ports::ServerPropertiesStore;

        let dir = TempDir::new("update");
        let path = dir.0.join("server.properties");
        fs::write(
            &path,
            "motd=Hello
white-list=false
",
        )
        .unwrap();
        set_property(&path, WHITE_LIST_KEY, "true").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.lines().any(|l| l == "white-list=true"), "{text}");
        assert!(text.lines().any(|l| l == "motd=Hello"), "{text}");

        // The writer applies updates in order and finishes them when dropped.
        let writer = PropertiesWriter::new(path.clone());
        writer.set(WHITE_LIST_KEY, "false");
        writer.set(WHITE_LIST_KEY, "true");
        writer.set(WHITE_LIST_KEY, "false");
        drop(writer);
        let props = Properties::parse(&fs::read_to_string(&path).unwrap());
        assert_eq!(props.get(WHITE_LIST_KEY), Some("false"));
        assert_eq!(props.get("motd"), Some("Hello"));

        // A missing file is created.
        let fresh = dir.0.join("new.properties");
        set_property(&fresh, WHITE_LIST_KEY, "true").unwrap();
        assert!(
            fs::read_to_string(&fresh)
                .unwrap()
                .contains("white-list=true")
        );
    }
}
