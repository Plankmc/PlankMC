//! `plank.toml`: Plank's own configuration next to `server.properties`.
//!
//! Tables: `[proxies]`, `[proxies.velocity]`, `[proxies.bungee-cord]`, `[auth]`, `[light]`,
//! `[ticks]`, `[levels]`, `[network]`, `[portals]`, `[technical]` and `[world]`;
//! `world-copy-on-incompatible` is a top-level key.
//!
//! Missing tables and missing fields use the defaults below. Unknown keys, wrong types and
//! malformed TOML are startup errors, so a typo never silently disables a setting.
//!
//! The proxy settings also come from the files of a Paper server (`config/paper-global.yml`,
//! `spigot.yml`, the old `paper.yml`): a key written in `plank.toml` wins, then those files,
//! then the default. `PAPER_VELOCITY_SECRET` is injected by the composition root and
//! overrides every file secret, only while Velocity forwarding is enabled.

use std::num::NonZeroU32;
use std::path::Path;

use plank_data::game_version::GameVersion;
use plank_types::{UnsupportedSettings, log_text};
use serde::Deserialize;
use toml::Spanned;
use toml::de::{DeTable, DeValue};
use tracing::{info, warn};

use crate::paper::{self, PaperProxies, PaperUnsupported, Stated};
use crate::{ConfigError, TomlErrorKind};

/// The environment variable Paper's start scripts use for the Velocity secret.
const VELOCITY_SECRET_ENV: &str = "PAPER_VELOCITY_SECRET";

/// A safe `line N, column M` for a TOML error, computed from its byte span and the input.
///
/// The raw `toml::de::Error` display includes the offending source line, which may contain
/// the Velocity secret, so only its span and message category are used.
fn toml_error_location(text: &str, source: &toml::de::Error) -> String {
    source.span().map_or_else(
        || "unknown location".to_owned(),
        |span| line_and_column(text, span.start),
    )
}

/// `line N, column M` of byte `at`.
fn line_and_column(text: &str, at: usize) -> String {
    let offset = at.min(text.len());
    let prefix = text.get(..offset).unwrap_or_default();
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map_or(0, |newline| newline + 1);
    let column = text
        .get(line_start..offset)
        .map_or(1, |line_text| line_text.chars().count() + 1);
    format!("line {line}, column {column}")
}

impl TomlErrorKind {
    /// The safe category of a `toml::de::Error` message. Only known prefixes are inspected;
    /// the message itself is never stored or printed.
    fn classify(message: &str) -> Self {
        if message.contains("unknown field") {
            Self::UnknownKey
        } else if message.contains("missing field") {
            Self::MissingKey
        } else if message.contains("invalid type")
            || message.contains("invalid value")
            || message.contains("unknown variant")
            || message.contains("did not match any variant")
        {
            Self::InvalidValue
        } else if message.contains("duplicate key") || message.contains("duplicate field") {
            Self::DuplicateKey
        } else {
            Self::Syntax
        }
    }
}

/// The dotted name and the value of the innermost key whose name or value holds byte `at`.
fn key_at<'a, 'i>(table: &'a DeTable<'i>, at: usize) -> Option<(String, &'a Spanned<DeValue<'i>>)> {
    for (key, value) in table {
        let name = key.get_ref().as_ref();
        if key.span().contains(&at) {
            return Some((name.to_owned(), value));
        }
        // The keys of a `[table]` lie outside the span of its header.
        if let DeValue::Table(inner) = value.get_ref()
            && let Some((below, value)) = key_at(inner, at)
        {
            return Some((format!("{name}.{below}"), value));
        }
        if value.span().contains(&at) {
            return Some((name.to_owned(), value));
        }
    }
    None
}

/// What the schema asks for, in our words, from the end of a parser message. That end names
/// types and our own keys and choices, never what the file holds.
fn allowed(key: &str, kind: TomlErrorKind, message: &str) -> Option<String> {
    // An unknown key has no value to hide: its message lists the keys there are.
    if key.contains("secret") && kind != TomlErrorKind::UnknownKey {
        return Some("a quoted text".to_owned());
    }
    if message.contains("is not a supported nether ceiling height")
        || message.contains("did not match any variant")
    {
        return Some("a height or \"disabled\"".to_owned());
    }
    if kind == TomlErrorKind::UnknownKey && message.contains("there are no fields") {
        return None;
    }
    let (_, expected) = message.rsplit_once(", expected ")?;
    let expected = expected.lines().next().unwrap_or_default();
    Some(match expected {
        "a boolean" => "true or false".to_owned(),
        "a string" => "a quoted text".to_owned(),
        "u8" | "u16" | "u32" | "u64" => "a whole number, 0 or more".to_owned(),
        "i8" | "i16" | "i32" | "i64" => "a whole number".to_owned(),
        "a nonzero u32" => "a whole number above 0".to_owned(),
        "a map" => "a table".to_owned(),
        table if table.starts_with("struct ") => "a table".to_owned(),
        other => other.to_owned(),
    })
}

/// The error for a `plank.toml` the parser refused: the line, the key, and what it may hold.
/// Nothing of a value is kept, except of the release name, which is no secret.
fn refused(path: &Path, text: &str, source: &toml::de::Error) -> ConfigError {
    let message = source.message();
    let kind = TomlErrorKind::classify(message);
    let mut location = toml_error_location(text, source);
    let mut detail = String::new();
    let document = DeTable::parse(text).ok();
    let found = document
        .as_ref()
        .zip(source.span())
        .and_then(|(document, span)| key_at(document.get_ref(), span.start));
    if message.contains("is not a supported game version") {
        let version = document
            .as_ref()
            .and_then(|document| document.get_ref().get("world"))
            .and_then(|world| world.get_ref().get("game-version"));
        if let Some(version) = version {
            location = line_and_column(text, version.span().start);
            let written = version.get_ref().as_str().unwrap_or_default();
            detail = format!(
                ": `world.game-version` is \"{}\", which is not a supported game version; \
                 supported: {}",
                log_text(written),
                plank_data::game_version::ALL_NAMES.join(", ")
            );
        }
    } else if let Some((key, _)) = found {
        detail = format!(": `{}`", log_text(&key));
        if let Some(allowed) = allowed(&key, kind, message) {
            let lead = if kind == TomlErrorKind::UnknownKey {
                "the keys there are"
            } else {
                "allowed is"
            };
            detail = format!("{detail}; {lead} {allowed}");
        }
    } else if kind == TomlErrorKind::DuplicateKey
        && let Some(key) = source.span().and_then(|span| text.get(span))
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    {
        detail = format!(": `{}`", log_text(key));
    }
    ConfigError::Toml {
        path: path.display().to_string(),
        location,
        kind,
        detail,
    }
}

/// `[technical]`: Plank's switch for the techniques Paper shuts, and Paper's four keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct TechnicalConfig {
    /// `mode` (default false): opens the four techniques.
    pub mode: bool,
    /// `allow-piston-duplication`, when written.
    pub allow_piston_duplication: Option<bool>,
    /// `allow-unsafe-end-portal-teleportation`, when written.
    pub allow_unsafe_end_portal_teleportation: Option<bool>,
    /// `allow-headless-pistons`, when written.
    pub allow_headless_pistons: Option<bool>,
    /// `allow-permanent-block-break-exploits`, when written.
    pub allow_permanent_block_break_exploits: Option<bool>,
}

/// The whole `plank.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct PlankConfig {
    /// Proxy forwarding settings.
    pub proxies: ProxiesConfig,
    /// Authentication settings.
    pub auth: AuthConfig,
    /// Light engine settings (M8).
    pub light: LightConfig,
    /// Scheduled-tick settings (M9).
    pub ticks: TicksConfig,
    /// Command-block settings.
    pub command_blocks: CommandBlocksConfig,
    /// Which levels are loaded (M12).
    pub levels: LevelsConfig,
    /// Network settings (`[network]`).
    pub network: NetworkConfig,
    /// Portal search and creation settings (`[portals]`).
    pub portals: PortalsConfig,
    /// Which Minecraft release the server speaks (M15).
    pub world: WorldSettings,
    /// What to do when a world needs a copy before it can run (v1.0: data packs).
    pub world_copy_on_incompatible: WorldCopyPolicy,
    /// `[technical]`: the switch for Paper's `unsupported-settings`.
    pub technical: TechnicalConfig,
    /// The techniques in effect, settled at load.
    #[serde(skip)]
    pub unsupported: UnsupportedSettings,
}

/// The `[world]` table: `game-version`, the release the server speaks.
///
/// Default 26.3. The value is a release name (`26.3`, `26.4` or `26.4.1`; the last two select
/// the same mode, which serves both releases); an unknown name is a startup error, so a typo
/// never silently selects another version. `--game-version` overrides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorldSettings {
    /// `game-version`.
    pub game_version: GameVersion,
}

/// The raw `[world]` table: the release name is parsed into a [`GameVersion`].
#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
struct WorldSettingsRepr {
    game_version: Option<String>,
}

impl<'de> serde::Deserialize<'de> for WorldSettings {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let repr = <WorldSettingsRepr as Deserialize>::deserialize(deserializer)?;
        let game_version = match repr.game_version {
            Some(text) => GameVersion::parse(&text).ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "invalid value: {text:?} is not a supported game version (supported: {})",
                    plank_data::game_version::ALL_NAMES.join(", ")
                ))
            })?,
            None => GameVersion::default(),
        };
        Ok(Self { game_version })
    }
}

/// What to do when a world cannot run as it is and a copy would keep the original intact:
/// `world-copy-on-incompatible` in `plank.toml`, overridden by `--world-copy` on the
/// command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorldCopyPolicy {
    /// Ask on the console (a non-interactive start acts as `no`).
    #[default]
    Ask,
    /// Make the copy and start on it without asking.
    Yes,
    /// Stop the server instead.
    No,
}

impl WorldCopyPolicy {
    /// The value as written in `plank.toml`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Yes => "yes",
            Self::No => "no",
        }
    }
}

/// The default connection throttle in milliseconds: Paper's `settings.connection-throttle`
/// in `bukkit.yml`.
pub const DEFAULT_CONNECTION_THROTTLE_MS: i64 = 4000;

/// Network settings: `[network]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct NetworkConfig {
    /// `connection-throttle`: the smallest interval in milliseconds between two login
    /// handshakes from one address; 0 or negative disables the throttle (Paper's
    /// `bukkit.yml` semantics).
    pub connection_throttle: i64,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            connection_throttle: DEFAULT_CONNECTION_THROTTLE_MS,
        }
    }
}

/// Portal settings: `[portals]`, Paper's per-world `environment` portal keys with their
/// names and defaults (128, 16, scaling on). Negative radii are startup errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the independent switches of [portals]"
)]
pub struct PortalsConfig {
    /// `portal-search-radius` (default 128): the search radius in the destination level,
    /// before the into-the-nether division by its coordinate scale.
    pub portal_search_radius: u32,
    /// `portal-create-radius` (default 16): the spiral radius when a portal is built.
    pub portal_create_radius: u32,
    /// `portal-search-vanilla-dimension-scaling` (default true): on the way into the
    /// nether the search radius is divided by the nether's coordinate scale (128 → 16).
    pub portal_search_vanilla_dimension_scaling: bool,
    /// `nether-ceiling-void-damage-height` (Paper's int-or-disabled, disabled by
    /// default): the Y at or above which the nether's void hurt falls, portals stop
    /// linking, and no portal is built.
    pub nether_ceiling_void_damage_height: NetherCeilingHeight,
    /// `enable-zombie-pigmen-portal-spawns` (Spigot's per-world switch, default true):
    /// whether nether portals spawn zombified piglins on their random tick at all.
    pub enable_zombie_pigmen_portal_spawns: bool,
    /// `nerf-pigmen-from-nether-portals` (Paper's `entities.behavior` switch, default
    /// false): portal-spawned piglins are spawned unaware (no AI).
    pub nerf_pigmen_from_nether_portals: bool,
    /// `disable-end-credits` (Paper's `misc` switch, default false): leaving the End
    /// marks the credits seen instead of showing them.
    pub disable_end_credits: bool,
}

/// Paper's `IntOr.Disabled` ceiling height: a Y level, or `"disabled"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetherCeilingHeight {
    /// No ceiling (`"disabled"`, the default).
    #[default]
    Disabled,
    /// Void damage from this Y up, and no portal linking or building at or above it.
    Height(u32),
}

impl<'de> serde::Deserialize<'de> for NetherCeilingHeight {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Height(u32),
            Text(String),
        }
        match Repr::deserialize(deserializer)? {
            Repr::Height(height) => Ok(Self::Height(height)),
            Repr::Text(text) if text == "disabled" => Ok(Self::Disabled),
            Repr::Text(text) => Err(serde::de::Error::custom(format!(
                "invalid value: {text:?} is not a supported nether ceiling height"
            ))),
        }
    }
}

impl Default for PortalsConfig {
    fn default() -> Self {
        Self {
            portal_search_radius: 128,
            portal_create_radius: 16,
            portal_search_vanilla_dimension_scaling: true,
            nether_ceiling_void_damage_height: NetherCeilingHeight::Disabled,
            enable_zombie_pigmen_portal_spawns: true,
            nerf_pigmen_from_nether_portals: false,
            disable_end_credits: false,
        }
    }
}

/// Which levels are loaded: `[levels]` (M12).
///
/// Plank has no `bukkit.yml`, so Bukkit's `settings.allow-end` lives here. The nether's
/// switch is `allow-nether` in `server.properties`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct LevelsConfig {
    /// `allow-end` (default true, as in Bukkit): whether the end level is loaded at all. Off,
    /// as on Paper, the end is neither loaded, ticked, listed at login nor saved; end portals
    /// do nothing, a player saved in the end joins the overworld at their saved position, and
    /// commands naming `minecraft:the_end` fail as for an unknown dimension.
    pub allow_end: bool,
}

impl Default for LevelsConfig {
    fn default() -> Self {
        Self { allow_end: true }
    }
}

/// The default of `[ticks] max-block-ticks` and `max-fluid-ticks` (M9 design D4; Paper's
/// world defaults).
pub const DEFAULT_MAX_TICKS: NonZeroU32 = match NonZeroU32::new(65_536) {
    Some(cap) => cap,
    None => NonZeroU32::MIN,
};

/// Scheduled-tick settings: `[ticks]` (M9 design D4).
///
/// Each game tick runs at most this many scheduled ticks of each kind, in their order; the
/// ones left over run in the next game tick, before anything scheduled later. The caps are
/// Paper's world settings of the same names. A value must be at least 1: 0, negative and
/// non-integer values are startup errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct TicksConfig {
    /// `max-block-ticks` (default 65 536, at least 1): the most scheduled block ticks one
    /// game tick runs.
    pub max_block_ticks: NonZeroU32,
    /// `max-fluid-ticks` (default 65 536, at least 1): the most scheduled fluid ticks one
    /// game tick runs.
    pub max_fluid_ticks: NonZeroU32,
}

impl Default for TicksConfig {
    fn default() -> Self {
        Self {
            max_block_ticks: DEFAULT_MAX_TICKS,
            max_fluid_ticks: DEFAULT_MAX_TICKS,
        }
    }
}

/// Command-block settings: `[command-blocks]`.
///
/// `permissions-level` is the permission level stored commands run with: gamemaster (2)
/// by default, as vanilla's `LevelBasedPermissionSet.GAMEMASTER` and Paper's default
/// world setting of the same name. Paper reads it per world from its world defaults;
/// Plank reads one global value here. Out-of-range values clamp to 0..=4 like vanilla's
/// `PermissionLevel.byId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct CommandBlocksConfig {
    /// `permissions-level` (default 2).
    pub permissions_level: i32,
}

impl Default for CommandBlocksConfig {
    fn default() -> Self {
        Self {
            permissions_level: 2,
        }
    }
}

/// The default of `[light] chunks-per-tick` (M7/M8 design D34).
pub const DEFAULT_LIGHT_CHUNKS_PER_TICK: u32 = 32;

/// Light engine settings: `[light]`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct LightConfig {
    /// `chunks-per-tick`: how many chunks the lighting step may light per tick (D34).
    pub chunks_per_tick: u32,
    /// `write-trusted`: whether light Plank computed is written in Starlight form and trusted
    /// again on reload (D36). On by default; off, computed light is written untrusted, so Paper
    /// and vanilla relight those chunks.
    pub write_trusted: bool,
}

impl Default for LightConfig {
    fn default() -> Self {
        Self {
            chunks_per_tick: DEFAULT_LIGHT_CHUNKS_PER_TICK,
            write_trusted: true,
        }
    }
}

/// Proxy forwarding settings for both supported proxies.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct ProxiesConfig {
    /// `proxy-protocol`: read a `HAProxy` PROXY protocol v1/v2 header before every connection
    /// (Paper's `proxies.proxy-protocol`). Off by default; when on, a connection without a
    /// valid header is closed.
    pub proxy_protocol: bool,
    /// Velocity modern forwarding.
    pub velocity: VelocityConfig,
    /// `BungeeCord` legacy forwarding.
    pub bungee_cord: BungeeConfig,
}

/// Velocity modern forwarding settings.
#[derive(Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct VelocityConfig {
    /// Whether modern forwarding is enabled.
    pub enabled: bool,
    /// Whether the proxy authenticates players.
    pub online_mode: bool,
    /// The shared forwarding secret. Never printed by [`std::fmt::Debug`].
    pub secret: String,
}

impl Default for VelocityConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            online_mode: true,
            secret: String::new(),
        }
    }
}

impl std::fmt::Debug for VelocityConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VelocityConfig")
            .field("enabled", &self.enabled)
            .field("online_mode", &self.online_mode)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// `BungeeCord` legacy forwarding settings.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct BungeeConfig {
    /// Whether legacy forwarding is enabled.
    pub enabled: bool,
    /// Whether the proxy authenticates players.
    pub online_mode: bool,
}

impl Default for BungeeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            online_mode: true,
        }
    }
}

/// Authentication settings.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct AuthConfig {
    /// A full discovery URL; `None` (or an empty file value) means production.
    pub discovery_url: Option<String>,
}

impl PlankConfig {
    /// Loads the configuration of the server folder `dir`: `plank.toml`, and for the proxy
    /// settings it leaves out, the Paper files. Missing files mean the defaults; no file is
    /// ever created or changed.
    ///
    /// `env` is the environment lookup, so tests can inject `PAPER_VELOCITY_SECRET` without
    /// touching the process environment.
    pub fn load_with_env(
        dir: &Path,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        Self::load_for(dir, None, env)
    }

    /// [`PlankConfig::load_with_env`] for a start that names its release on the command
    /// line, which wins over `[world] game-version`. The release decides where Paper keeps
    /// the `BungeeCord` switch.
    pub fn load_for(
        dir: &Path,
        game_version: Option<GameVersion>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let (mut config, written) = Self::read_plank_toml(dir)?;
        if let Some(version) = game_version {
            config.world.game_version = version;
        }
        let files = paper::read(dir, config.world.game_version)?;
        config.settle_unsupported(files.unsupported);
        config.settle_proxies(&written, files, env);
        Ok(config)
    }

    /// Whether `<dir>/plank.toml` chooses a release with `[world] game-version`. A file that
    /// cannot be read or parsed counts as a choice: the load of it stops the start.
    pub fn chooses_game_version(dir: &Path) -> bool {
        match std::fs::read_to_string(dir.join("plank.toml")) {
            Ok(text) => toml::from_str::<toml::Table>(&text)
                .ok()
                .is_none_or(|table| {
                    table
                        .get("world")
                        .and_then(|world| world.get("game-version"))
                        .is_some()
                }),
            Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        }
    }

    /// `<dir>/plank.toml`, or the defaults when it does not exist, with the proxy keys it
    /// writes.
    fn read_plank_toml(dir: &Path) -> Result<(Self, WrittenKeys), ConfigError> {
        let path = dir.join("plank.toml");
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((Self::default(), WrittenKeys::default()));
            }
            Err(source) => {
                return Err(ConfigError::Io {
                    path: path.display().to_string(),
                    source,
                });
            }
        };
        let refused = |source: toml::de::Error| refused(&path, &text, &source);
        let mut config: Self = toml::from_str(&text).map_err(refused)?;
        let table: toml::Table = toml::from_str(&text).map_err(refused)?;
        // An empty value means production discovery, exactly like an absent key.
        if config.auth.discovery_url.as_deref() == Some("") {
            config.auth.discovery_url = None;
        }
        let written = WrittenKeys::of(&table, &config);
        Ok((config, written))
    }

    /// Settles each technique: a key written in `[technical]`, else `mode = true`, else
    /// the Paper file, else false.
    fn settle_unsupported(&mut self, files: PaperUnsupported) {
        let technical = self.technical;
        let settle = |written: Option<bool>, file: Option<bool>| {
            written
                .or(technical.mode.then_some(true))
                .or(file)
                .unwrap_or(false)
        };
        self.unsupported = UnsupportedSettings {
            allow_piston_duplication: settle(
                technical.allow_piston_duplication,
                files.allow_piston_duplication,
            ),
            allow_unsafe_end_portal_teleportation: settle(
                technical.allow_unsafe_end_portal_teleportation,
                files.allow_unsafe_end_portal_teleportation,
            ),
            allow_headless_pistons: settle(
                technical.allow_headless_pistons,
                files.allow_headless_pistons,
            ),
            allow_permanent_block_break_exploits: settle(
                technical.allow_permanent_block_break_exploits,
                files.allow_permanent_block_break_exploits,
            ),
        };
        if let Some(line) = self.techniques_line() {
            info!("{line}");
        }
    }

    /// The line a start logs when a technique is open; none at the defaults.
    fn techniques_line(&self) -> Option<String> {
        let settings = self.unsupported;
        let open: Vec<&str> = [
            (
                "allow-piston-duplication",
                settings.allow_piston_duplication,
            ),
            (
                "allow-unsafe-end-portal-teleportation",
                settings.allow_unsafe_end_portal_teleportation,
            ),
            ("allow-headless-pistons", settings.allow_headless_pistons),
            (
                "allow-permanent-block-break-exploits",
                settings.allow_permanent_block_break_exploits,
            ),
        ]
        .into_iter()
        .filter_map(|(key, on)| on.then_some(key))
        .collect();
        (!open.is_empty()).then(|| {
            format!(
                "Unsupported settings are on, players can duplicate items or break protected \
                 blocks: {}",
                open.join(", ")
            )
        })
    }

    /// Fills the proxy keys `plank.toml` does not write from the Paper files, then applies
    /// the environment secret, and logs where the settings came from.
    fn settle_proxies(
        &mut self,
        written: &WrittenKeys,
        files: PaperProxies,
        env: impl Fn(&str) -> Option<String>,
    ) {
        let mut settled = Settled::default();
        let proxies = &mut self.proxies;
        settled.key(
            "proxies.velocity.enabled",
            &mut proxies.velocity.enabled,
            written.velocity_enabled,
            files.velocity_enabled,
        );
        settled.key(
            "proxies.velocity.online-mode",
            &mut proxies.velocity.online_mode,
            written.velocity_online_mode,
            files.velocity_online_mode,
        );
        // Paper looks at the environment only when Velocity is switched on.
        let env_secret = proxies
            .velocity
            .enabled
            .then(|| env(VELOCITY_SECRET_ENV))
            .flatten()
            .filter(|secret| !secret.is_empty());
        settled.key(
            "proxies.velocity.secret",
            &mut proxies.velocity.secret,
            written.velocity_secret,
            // The environment replaces both secrets, so they cannot disagree.
            files
                .velocity_secret
                .filter(|_| env_secret.is_none() || !written.velocity_secret),
        );
        if let Some(secret) = env_secret {
            proxies.velocity.secret = secret;
        }
        settled.key(
            "proxies.bungee-cord.enabled",
            &mut proxies.bungee_cord.enabled,
            written.bungee_enabled,
            files.bungee_enabled,
        );
        settled.key(
            "proxies.bungee-cord.online-mode",
            &mut proxies.bungee_cord.online_mode,
            written.bungee_online_mode,
            files.bungee_online_mode,
        );
        settled.key(
            "proxies.proxy-protocol",
            &mut proxies.proxy_protocol,
            written.proxy_protocol,
            files.proxy_protocol,
        );

        for note in &files.notes {
            warn!("{note}");
        }
        if !settled.sources.is_empty() {
            let on = |on: bool| if on { "on" } else { "off" };
            info!(
                "Proxy forwarding settings read from {}: Velocity {}, BungeeCord {}, PROXY \
                 protocol {}",
                settled.sources.join(" and "),
                on(self.effective_velocity_enabled()),
                on(self.effective_bungee_enabled()),
                on(self.proxies.proxy_protocol),
            );
        }
        if !settled.disagreements.is_empty() {
            warn!(
                "plank.toml and the Paper files disagree; plank.toml is used for {}",
                settled.disagreements.join(", ")
            );
        }
    }

    /// Whether Velocity forwarding is effectively enabled: enabled in the file **and** a
    /// non-empty secret (file or environment) is configured.
    pub fn effective_velocity_enabled(&self) -> bool {
        self.proxies.velocity.enabled && !self.proxies.velocity.secret.is_empty()
    }

    /// Whether `BungeeCord` forwarding is effectively enabled: its own switch, unless it
    /// gives way to Velocity.
    pub fn effective_bungee_enabled(&self) -> bool {
        self.proxies.bungee_cord.enabled && !self.bungee_yields_to_velocity()
    }

    /// Whether `BungeeCord` forwarding is switched on but not used: from 26.4 Paper runs
    /// only one of the two, and Velocity wins.
    pub fn bungee_yields_to_velocity(&self) -> bool {
        self.proxies.bungee_cord.enabled
            && self.world.game_version == GameVersion::V26_4
            && self.effective_velocity_enabled()
    }

    /// The online mode the login pipeline uses: vanilla `online-mode` or an effectively
    /// enabled proxy that authenticates players.
    pub fn proxy_online_mode(&self, online_mode: bool) -> bool {
        online_mode
            || (self.effective_bungee_enabled() && self.proxies.bungee_cord.online_mode)
            || (self.effective_velocity_enabled() && self.proxies.velocity.online_mode)
    }
}

/// The proxy keys `plank.toml` writes itself.
#[derive(Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one independent flag for each key"
)]
struct WrittenKeys {
    proxy_protocol: bool,
    velocity_enabled: bool,
    velocity_online_mode: bool,
    velocity_secret: bool,
    bungee_enabled: bool,
    bungee_online_mode: bool,
}

impl WrittenKeys {
    fn of(table: &toml::Table, config: &PlankConfig) -> Self {
        let proxies = table.get("proxies").and_then(toml::Value::as_table);
        let has = |section: &str, key: &str| {
            proxies
                .and_then(|proxies| proxies.get(section))
                .and_then(toml::Value::as_table)
                .is_some_and(|section| section.contains_key(key))
        };
        Self {
            proxy_protocol: proxies.is_some_and(|proxies| proxies.contains_key("proxy-protocol")),
            velocity_enabled: has("velocity", "enabled"),
            velocity_online_mode: has("velocity", "online-mode"),
            // An empty secret can never work, so it does not hide one from the Paper files.
            velocity_secret: !config.proxies.velocity.secret.is_empty(),
            bungee_enabled: has("bungee-cord", "enabled"),
            bungee_online_mode: has("bungee-cord", "online-mode"),
        }
    }
}

/// Which files the proxy settings came from, and where `plank.toml` and a Paper file differ.
#[derive(Default)]
struct Settled {
    sources: Vec<&'static str>,
    disagreements: Vec<String>,
}

impl Settled {
    fn source(&mut self, file: &'static str) {
        if !self.sources.contains(&file) {
            self.sources.push(file);
        }
    }

    /// One key: a value written in `plank.toml` wins, then the Paper file's, then the
    /// default already in `slot`. Only the key is ever named, never a value.
    fn key<T: PartialEq>(
        &mut self,
        name: &str,
        slot: &mut T,
        written: bool,
        stated: Option<Stated<T>>,
    ) {
        if written {
            self.source("plank.toml");
            if let Some(stated) = stated
                && stated.value != *slot
            {
                self.disagreements
                    .push(format!("{name} (not as in {})", stated.file));
            }
        } else if let Some(stated) = stated {
            self.source(stated.file);
            *slot = stated.value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_contract() {
        let config = PlankConfig::default();
        assert_eq!(
            config.proxies.velocity,
            VelocityConfig {
                enabled: false,
                online_mode: true,
                secret: String::new(),
            }
        );
        assert!(!config.proxies.proxy_protocol);
        assert_eq!(
            config.proxies.bungee_cord,
            BungeeConfig {
                enabled: false,
                online_mode: true,
            }
        );
        assert_eq!(config.auth.discovery_url, None);
        assert_eq!(config.light.chunks_per_tick, 32);
        assert!(config.light.write_trusted);
        assert!(!config.effective_velocity_enabled());
        assert!(!config.effective_bungee_enabled());
        assert!(!config.proxy_online_mode(false));
        assert!(config.proxy_online_mode(true));
    }

    #[test]
    fn the_start_line_names_the_open_techniques_only() {
        let mut config = PlankConfig::default();
        assert_eq!(config.techniques_line(), None);
        config.unsupported.allow_piston_duplication = true;
        config.unsupported.allow_headless_pistons = true;
        let line = config.techniques_line().unwrap();
        assert!(
            line.ends_with(": allow-piston-duplication, allow-headless-pistons"),
            "{line}"
        );
    }

    #[test]
    fn debug_redacts_the_velocity_secret() {
        let secret = "super-secret-forwarding-key";
        let config = PlankConfig {
            proxies: ProxiesConfig {
                proxy_protocol: false,
                velocity: VelocityConfig {
                    enabled: true,
                    online_mode: true,
                    secret: secret.to_owned(),
                },
                bungee_cord: BungeeConfig::default(),
            },
            auth: AuthConfig::default(),
            light: LightConfig::default(),
            ticks: TicksConfig::default(),
            command_blocks: CommandBlocksConfig::default(),
            levels: LevelsConfig::default(),
            network: NetworkConfig::default(),
            portals: PortalsConfig::default(),
            world: WorldSettings::default(),
            technical: TechnicalConfig::default(),
            unsupported: UnsupportedSettings::default(),
            world_copy_on_incompatible: WorldCopyPolicy::Ask,
        };

        for rendered in [
            format!("{:?}", config.proxies.velocity),
            format!("{config:?}"),
        ] {
            assert!(
                !rendered.contains(secret),
                "Debug leaked the forwarding secret: {rendered}"
            );
            assert!(rendered.contains("<redacted>"));
        }
    }

    #[test]
    fn proxy_online_mode_uses_only_effective_proxies() {
        let mut config = PlankConfig::default();

        config.proxies.bungee_cord.enabled = true;
        assert!(config.proxy_online_mode(false));
        assert!(config.proxy_online_mode(true));
        config.proxies.bungee_cord.online_mode = false;
        assert!(!config.proxy_online_mode(false));
        config.proxies.bungee_cord.enabled = false;

        config.proxies.velocity.enabled = true;
        // No secret yet: Velocity is effectively disabled.
        assert!(!config.effective_velocity_enabled());
        assert!(!config.proxy_online_mode(false));
        config.proxies.velocity.secret = "secret".to_owned();
        assert!(config.effective_velocity_enabled());
        assert!(config.proxy_online_mode(false));
        config.proxies.velocity.online_mode = false;
        assert!(!config.proxy_online_mode(false));
        assert!(config.proxy_online_mode(true));
    }

    fn load_text(text: &str) -> Result<PlankConfig, ConfigError> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir =
            std::env::temp_dir().join(format!("plank-toml-light-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("plank.toml"), text).unwrap();
        let result = PlankConfig::load_with_env(&dir, |_| None);
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    /// The names of the `pub` fields of the `struct <name>` block in `source`.
    fn struct_fields(source: &str, name: &str) -> Vec<String> {
        let needle = format!("struct {name} {{");
        let after = source
            .split(&needle)
            .nth(1)
            .unwrap_or_else(|| panic!("no struct {name} in plank_toml.rs"));
        let block = after.split("\n}").next().unwrap_or_default();
        let mut fields = Vec::new();
        for line in block.lines() {
            let Some(rest) = line.trim().strip_prefix("pub ") else {
                continue;
            };
            let Some((field, _)) = rest.split_once(':') else {
                continue;
            };
            let field = field.trim();
            if !field.is_empty() && field.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
                fields.push(field.to_owned());
            }
        }
        fields
    }

    /// `packaging/plank.example.toml` lists every key of this file, commented out at its
    /// default (the four optional keys of `[technical]` are described, without a value):
    /// uncommenting all of its key lines parses to the defaults, and the keys it lists are exactly the fields of the structs above (the tables they skipped are not
    /// keys), so a key this file gains makes the test fail until the example lists it too.
    #[test]
    fn the_example_file_lists_every_key_at_its_default() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let example =
            std::fs::read_to_string(manifest.join("../../packaging/plank.example.toml")).unwrap();
        let source = std::fs::read_to_string(manifest.join("src/plank_toml.rs")).unwrap();

        // Each struct with the table its keys live in, and its fields that are tables.
        let shape: &[(&str, &str, &[&str])] = &[
            (
                "PlankConfig",
                "",
                &[
                    "proxies",
                    "auth",
                    "light",
                    "ticks",
                    "command_blocks",
                    "levels",
                    "network",
                    "portals",
                    "technical",
                    "world",
                    // Settled at load, not a key.
                    "unsupported",
                ],
            ),
            ("ProxiesConfig", "proxies", &["velocity", "bungee_cord"]),
            ("VelocityConfig", "proxies.velocity", &[]),
            ("BungeeConfig", "proxies.bungee-cord", &[]),
            ("AuthConfig", "auth", &[]),
            ("LightConfig", "light", &[]),
            ("TicksConfig", "ticks", &[]),
            ("CommandBlocksConfig", "command-blocks", &[]),
            ("LevelsConfig", "levels", &[]),
            ("NetworkConfig", "network", &[]),
            ("PortalsConfig", "portals", &[]),
            ("TechnicalConfig", "technical", &[]),
            ("WorldSettings", "world", &[]),
        ];
        let mut expected = std::collections::BTreeSet::new();
        for &(name, prefix, skip) in shape {
            for field in struct_fields(&source, name) {
                if skip.contains(&field.as_str()) {
                    continue;
                }
                let key = field.replace('_', "-");
                expected.insert(if prefix.is_empty() {
                    key
                } else {
                    format!("{prefix}.{key}")
                });
            }
        }

        let mut listed = std::collections::BTreeSet::new();
        let mut table = String::new();
        let mut uncommented = String::new();
        for line in example.lines() {
            let trimmed = line.trim();
            let mut shown = line;
            if let Some(header) = trimmed
                .strip_prefix('[')
                .and_then(|header| header.strip_suffix(']'))
            {
                table = header.to_owned();
            } else if let Some(rest) = trimmed.strip_prefix('#') {
                let rest = rest.trim_start();
                let key = rest.split_once('=').map_or("", |(key, _)| key.trim());
                if !key.is_empty() && key.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
                    listed.insert(if table.is_empty() {
                        key.to_owned()
                    } else {
                        format!("{table}.{key}")
                    });
                    shown = rest;
                } else if table == "technical"
                    && let Some((key, _)) = rest.split_once(": ")
                    && key.starts_with("allow-")
                {
                    // Described only: a written value, `false` too, would win over `mode`.
                    listed.insert(format!("{table}.{key}"));
                }
            }
            uncommented.push_str(shown);
            uncommented.push('\n');
        }

        assert_eq!(
            listed, expected,
            "packaging/plank.example.toml does not list exactly the keys of plank_toml.rs"
        );
        assert_eq!(load_text(&uncommented).unwrap(), PlankConfig::default());
    }

    #[test]
    fn light_table_is_read_with_defaults() {
        let config = load_text("[light]\nchunks-per-tick = 8\nwrite-trusted = false\n").unwrap();
        assert_eq!(
            config.light,
            LightConfig {
                chunks_per_tick: 8,
                write_trusted: false,
            }
        );
        let partial = load_text("[light]\nwrite-trusted = false\n").unwrap();
        assert_eq!(partial.light.chunks_per_tick, DEFAULT_LIGHT_CHUNKS_PER_TICK);
        assert!(!partial.light.write_trusted);
        // D36: trusted light is written by default.
        assert_eq!(load_text("").unwrap().light, LightConfig::default());
        assert!(LightConfig::default().write_trusted);
        assert!(matches!(
            load_text("[light]\nchunks-per-tik = 8\n"),
            Err(ConfigError::Toml {
                kind: TomlErrorKind::UnknownKey,
                ..
            })
        ));
        assert!(load_text("[light]\nchunks-per-tick = -1\n").is_err());
    }

    /// M12: `[levels] allow-end`, on by default as in Bukkit.
    #[test]
    fn levels_table_is_read_with_defaults() {
        assert!(PlankConfig::default().levels.allow_end);
        assert!(load_text("").unwrap().levels.allow_end);
        assert!(load_text("[levels]\n").unwrap().levels.allow_end);
        assert!(
            !load_text("[levels]\nallow-end = false\n")
                .unwrap()
                .levels
                .allow_end
        );
        assert!(matches!(
            load_text("[levels]\nallow-end = \"no\"\n"),
            Err(ConfigError::Toml {
                kind: TomlErrorKind::InvalidValue,
                ..
            })
        ));
        assert!(matches!(
            load_text("[levels]\nallow-nether = false\n"),
            Err(ConfigError::Toml {
                kind: TomlErrorKind::UnknownKey,
                ..
            })
        ));
    }

    /// Paper's portal environment settings (`environment.portal-search-radius` 128,
    /// `portal-create-radius` 16, `portal-search-vanilla-dimension-scaling` true), read
    /// from `[portals]` with those names and defaults.
    #[test]
    fn portals_table_is_read_with_defaults() {
        let config = PlankConfig::default().portals;
        assert_eq!(config.portal_search_radius, 128);
        assert_eq!(config.portal_create_radius, 16);
        assert!(config.portal_search_vanilla_dimension_scaling);
        assert_eq!(load_text("").unwrap().portals, config);
        let partial = load_text("[portals]\nportal-search-radius = 32\n").unwrap();
        assert_eq!(partial.portals.portal_search_radius, 32);
        assert_eq!(partial.portals.portal_create_radius, 16);
        let full = load_text(
            "[portals]\nportal-create-radius = 4\nportal-search-vanilla-dimension-scaling = false\n",
        )
        .unwrap();
        assert_eq!(full.portals.portal_create_radius, 4);
        assert!(!full.portals.portal_search_vanilla_dimension_scaling);
        assert!(matches!(
            load_text("[portals]\nportal-search-radius = -1\n"),
            Err(ConfigError::Toml {
                kind: TomlErrorKind::InvalidValue,
                ..
            })
        ));
        assert!(matches!(
            load_text("[portals]\nportal-radius = 32\n"),
            Err(ConfigError::Toml {
                kind: TomlErrorKind::UnknownKey,
                ..
            })
        ));
        // Paper's `environment.nether-ceiling-void-damage-height` is an int-or-disabled:
        // disabled by default, a height when given, "disabled" when spelled out.
        assert_eq!(
            PlankConfig::default()
                .portals
                .nether_ceiling_void_damage_height,
            NetherCeilingHeight::Disabled
        );
        assert_eq!(
            load_text("[portals]\nnether-ceiling-void-damage-height = 128\n")
                .unwrap()
                .portals
                .nether_ceiling_void_damage_height,
            NetherCeilingHeight::Height(128)
        );
        assert_eq!(
            load_text("[portals]\nnether-ceiling-void-damage-height = \"disabled\"\n")
                .unwrap()
                .portals
                .nether_ceiling_void_damage_height,
            NetherCeilingHeight::Disabled
        );
        assert!(load_text("[portals]\nnether-ceiling-void-damage-height = -1\n").is_err());
        assert!(load_text("[portals]\nnether-ceiling-void-damage-height = \"off\"\n").is_err());
        // The portal piglin switches: Spigot's spawn switch (on by default) and Paper's
        // AI switch (off by default).
        assert!(config.enable_zombie_pigmen_portal_spawns);
        assert!(!config.nerf_pigmen_from_nether_portals);
        let piglins = load_text("[portals]\nnerf-pigmen-from-nether-portals = true\n").unwrap();
        assert!(piglins.portals.nerf_pigmen_from_nether_portals);
        assert!(piglins.portals.enable_zombie_pigmen_portal_spawns);
        let off = load_text("[portals]\nenable-zombie-pigmen-portal-spawns = false\n").unwrap();
        assert!(!off.portals.enable_zombie_pigmen_portal_spawns);
        // Paper's `misc.disable-end-credits`, off by default.
        assert!(!config.disable_end_credits);
        let credits = load_text("[portals]\ndisable-end-credits = true\n").unwrap();
        assert!(credits.portals.disable_end_credits);
    }

    #[test]
    fn only_a_written_game_version_is_a_choice() {
        let dir = std::env::temp_dir().join(format!("plank-toml-choice-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("plank.toml"));
        assert!(!PlankConfig::chooses_game_version(&dir));
        for (text, chosen) in [
            ("", false),
            ("[world]\n# game-version = \"26.4\"\n", false),
            ("[world]\ngame-version = \"26.3\"\n", true),
            ("world.game-version = \"26.4.1\"\n", true),
            // Not to be read: the load stops the start.
            ("[world\n", true),
        ] {
            std::fs::write(dir.join("plank.toml"), text).unwrap();
            assert_eq!(PlankConfig::chooses_game_version(&dir), chosen, "{text:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M15: `[world] game-version`, 26.3 by default, parsed from a release name.
    #[test]
    fn world_table_selects_the_game_version() {
        assert_eq!(
            PlankConfig::default().world.game_version,
            GameVersion::V26_3
        );
        assert_eq!(
            load_text("").unwrap().world.game_version,
            GameVersion::V26_3
        );
        assert_eq!(
            load_text("[world]\ngame-version = \"26.4\"\n")
                .unwrap()
                .world
                .game_version,
            GameVersion::V26_4
        );
        // Both names of the 26.4 mode select it.
        assert_eq!(
            load_text("[world]\ngame-version = \"26.4.1\"\n")
                .unwrap()
                .world
                .game_version,
            GameVersion::V26_4
        );
        assert!(matches!(
            load_text("[world]\ngame-version = \"26.5\"\n"),
            Err(ConfigError::Toml {
                kind: TomlErrorKind::InvalidValue,
                ..
            })
        ));
        assert!(matches!(
            load_text("[world]\nversion = \"26.4\"\n"),
            Err(ConfigError::Toml {
                kind: TomlErrorKind::UnknownKey,
                ..
            })
        ));
    }

    /// The top-level `world-copy-on-incompatible` policy: ask by default, yes/no when set.
    #[test]
    fn world_copy_policy_is_read_with_defaults() {
        assert_eq!(
            PlankConfig::default().world_copy_on_incompatible,
            WorldCopyPolicy::Ask
        );
        assert_eq!(WorldCopyPolicy::default().as_str(), "ask");
        assert_eq!(
            load_text("").unwrap().world_copy_on_incompatible,
            WorldCopyPolicy::Ask
        );
        for (text, expected) in [
            (
                "world-copy-on-incompatible = \"yes\"\n",
                WorldCopyPolicy::Yes,
            ),
            ("world-copy-on-incompatible = \"no\"\n", WorldCopyPolicy::No),
            (
                "world-copy-on-incompatible = \"ask\"\n",
                WorldCopyPolicy::Ask,
            ),
        ] {
            assert_eq!(
                load_text(text).unwrap().world_copy_on_incompatible,
                expected
            );
        }
        assert!(load_text("world-copy-on-incompatible = \"maybe\"\n").is_err());
        assert!(load_text("world-copy-on-incompatible = true\n").is_err());
        assert!(load_text("world-copy = \"yes\"\n").is_err());
    }

    /// The connection throttle: Paper's `settings.connection-throttle` default of 4000 ms,
    /// and -1 (or 0) disables it, as in `bukkit.yml`.
    #[test]
    fn network_table_connection_throttle() {
        assert_eq!(PlankConfig::default().network.connection_throttle, 4000);
        assert_eq!(
            load_text("[network]\nconnection-throttle = -1\n")
                .unwrap()
                .network
                .connection_throttle,
            -1
        );
        assert_eq!(
            load_text("[network]\nconnection-throttle = 0\n")
                .unwrap()
                .network
                .connection_throttle,
            0
        );
        assert!(load_text("[network]\nconnection-throttle = \"4000\"\n").is_err());
        assert!(matches!(
            load_text("[network]\nconnection-throttle-ms = 4000\n"),
            Err(ConfigError::Toml {
                kind: TomlErrorKind::UnknownKey,
                ..
            })
        ));
    }

    /// `[command-blocks] permissions-level`: gamemaster (2) by default.
    #[test]
    fn command_block_level_from_plank_toml() {
        assert_eq!(PlankConfig::default().command_blocks.permissions_level, 2);
        assert_eq!(
            load_text("").unwrap().command_blocks,
            CommandBlocksConfig::default()
        );
        let config = load_text("[command-blocks]\npermissions-level = 1\n").unwrap();
        assert_eq!(config.command_blocks.permissions_level, 1);
        let config = load_text("[command-blocks]\npermissions-level = 0\n").unwrap();
        assert_eq!(config.command_blocks.permissions_level, 0);
    }

    /// M9 D4: `[ticks] max-block-ticks` and `max-fluid-ticks`, Paper's 65 536 by default, at
    /// least 1.
    #[test]
    fn caps_from_plank_toml() {
        let cap = |value: u32| NonZeroU32::new(value).unwrap();
        assert_eq!(DEFAULT_MAX_TICKS.get(), 65_536);
        assert_eq!(
            PlankConfig::default().ticks,
            TicksConfig {
                max_block_ticks: cap(65_536),
                max_fluid_ticks: cap(65_536),
            }
        );
        assert_eq!(load_text("").unwrap().ticks, TicksConfig::default());
        let config = load_text("[ticks]\nmax-block-ticks = 10\nmax-fluid-ticks = 1\n").unwrap();
        assert_eq!(config.ticks.max_block_ticks, cap(10));
        assert_eq!(config.ticks.max_fluid_ticks, cap(1));
        let partial = load_text("[ticks]\nmax-fluid-ticks = 300\n").unwrap();
        assert_eq!(partial.ticks.max_block_ticks, DEFAULT_MAX_TICKS);
        assert_eq!(partial.ticks.max_fluid_ticks, cap(300));
        // Below the minimum, negative, not an integer, unknown keys: startup errors.
        for text in [
            "[ticks]\nmax-block-ticks = 0\n",
            "[ticks]\nmax-fluid-ticks = -5\n",
            "[ticks]\nmax-fluid-ticks = 1.5\n",
            "[ticks]\nmax-block-ticks = \"lots\"\n",
        ] {
            assert!(
                matches!(
                    load_text(text),
                    Err(ConfigError::Toml {
                        kind: TomlErrorKind::InvalidValue,
                        ..
                    })
                ),
                "{text}"
            );
        }
        assert!(matches!(
            load_text("[ticks]\nmax-random-ticks = 5\n"),
            Err(ConfigError::Toml {
                kind: TomlErrorKind::UnknownKey,
                ..
            })
        ));
    }

    fn message(text: &str) -> String {
        load_text(text).unwrap_err().to_string()
    }

    /// The message names the line, the key and what the key may hold, and never a value.
    #[test]
    fn an_error_names_the_key_and_what_is_allowed() {
        for (text, expected) in [
            (
                "world-copy-on-incompatible = \"always\"\n",
                "line 1, column 30: invalid configuration value: `world-copy-on-incompatible`; \
                 allowed is one of `ask`, `yes`, `no`",
            ),
            (
                "[levels]\nallow-end = \"no\"\n",
                "line 2, column 13: invalid configuration value: `levels.allow-end`; allowed is \
                 true or false",
            ),
            (
                "[levels]\nallow-nether = false\n",
                "line 2, column 1: unknown configuration key: `levels.allow-nether`; the keys \
                 there are `allow-end`",
            ),
            (
                "[proxies.velocity]\nenabled = true\nsecret = 987654321\n",
                "line 3, column 10: invalid configuration value: `proxies.velocity.secret`; \
                 allowed is a quoted text",
            ),
            (
                "[proxies]\nsecret = \"987654321\"\n",
                "line 2, column 1: unknown configuration key: `proxies.secret`; the keys there \
                 are one of `proxy-protocol`, `velocity`, `bungee-cord`",
            ),
            (
                "[proxies]\nvelocity = \"987654321\"\n",
                "line 2, column 12: invalid configuration value: `proxies.velocity`; allowed is \
                 a table",
            ),
            (
                "[portals]\nnether-ceiling-void-damage-height = true\n",
                "line 2, column 37: invalid configuration value: \
                 `portals.nether-ceiling-void-damage-height`; allowed is a height or \"disabled\"",
            ),
            (
                "[levels]\nallow-end = true\nallow-end = true\n",
                "line 3, column 1: duplicate configuration key: `allow-end`",
            ),
        ] {
            let message = message(text);
            assert!(message.ends_with(expected), "{text}: {message}");
            assert!(!message.contains("987654321"), "{message}");
        }
    }

    #[test]
    fn a_wrong_game_version_says_which_are_supported() {
        let message = message("[world]\ngame-version = \"26.2\\u001b\"\n");
        assert!(
            message.ends_with(
                "line 2, column 16: invalid configuration value: `world.game-version` is \
                 \"26.2 \", which is not a supported game version; supported: 26.3, 26.4, 26.4.1"
            ),
            "{message}"
        );
    }

    /// A broken line may be part of a secret: nothing of it is shown.
    #[test]
    fn a_syntax_error_shows_no_key() {
        let message = message("[proxies.velocity]\nsecret = 987654321abc\n");
        assert!(message.ends_with("invalid TOML syntax"), "{message}");
        assert!(!message.contains("987654321"), "{message}");
    }
}
