//! # plank-config
//!
//! **Layer:** adapter.
//!
//! Reads and writes `server.properties` with vanilla's keys and defaults, so an existing
//! vanilla or Paper `server.properties` works unchanged. Keys Plank does not use yet are kept
//! when the file is rewritten.

#![forbid(unsafe_code)]

mod properties;

use std::fs;
use std::path::Path;

use plank_types::{Difficulty, GameMode};

pub use properties::Properties;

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
}

/// The subset of `server.properties` Plank uses, with vanilla defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// `enforce-secure-profile`.
    pub enforce_secure_profile: bool,
    /// `view-distance`.
    pub view_distance: u8,
    /// `simulation-distance`.
    pub simulation_distance: u8,
    /// `gamemode`.
    pub game_mode: GameMode,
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
    /// `network-compression-threshold` (negative = disabled).
    pub network_compression_threshold: i32,
}

/// Vanilla defaults (`DedicatedServerProperties`), as written to a new `server.properties`.
const DEFAULTS: &[(&str, &str)] = &[
    ("difficulty", "easy"),
    ("enforce-secure-profile", "true"),
    ("gamemode", "survival"),
    ("hardcore", "false"),
    ("level-name", "world"),
    ("level-seed", ""),
    ("level-type", "minecraft\\:normal"),
    ("max-players", "20"),
    ("motd", "A Minecraft Server"),
    ("network-compression-threshold", "256"),
    ("online-mode", "true"),
    ("server-ip", ""),
    ("server-port", "25565"),
    ("simulation-distance", "10"),
    ("view-distance", "10"),
];

impl ServerProperties {
    /// Loads `path`, creating it with vanilla defaults if it does not exist, and adding any
    /// missing keys Plank knows about.
    pub fn load_or_create(path: &Path) -> Result<Self, ConfigError> {
        let io_err = |source| ConfigError::Io {
            path: path.display().to_string(),
            source,
        };
        let mut props = match fs::read_to_string(path) {
            Ok(text) => Properties::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Properties::default(),
            Err(e) => return Err(io_err(e)),
        };
        let mut changed = false;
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
        if changed {
            fs::write(path, props.to_file_string()).map_err(io_err)?;
        }
        Self::from_properties(&props)
    }

    /// Builds the typed view of parsed properties (missing keys use defaults).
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
        let parse_bool = |key: &str| -> Result<bool, ConfigError> {
            let value = get(key);
            match value.as_str() {
                "true" => Ok(true),
                "false" => Ok(false),
                _ => Err(invalid(key, &value)),
            }
        };
        macro_rules! parse_num {
            ($key:expr) => {{
                let value = get($key);
                value.trim().parse().map_err(|_| invalid($key, &value))?
            }};
        }
        let game_mode_raw = get("gamemode");
        let difficulty_raw = get("difficulty");
        Ok(Self {
            server_ip: get("server-ip"),
            server_port: parse_num!("server-port"),
            motd: get("motd"),
            max_players: parse_num!("max-players"),
            online_mode: parse_bool("online-mode")?,
            enforce_secure_profile: parse_bool("enforce-secure-profile")?,
            view_distance: parse_num!("view-distance"),
            simulation_distance: parse_num!("simulation-distance"),
            game_mode: GameMode::from_name(&game_mode_raw)
                .ok_or_else(|| invalid("gamemode", &game_mode_raw))?,
            difficulty: Difficulty::from_name(&difficulty_raw)
                .ok_or_else(|| invalid("difficulty", &difficulty_raw))?,
            hardcore: parse_bool("hardcore")?,
            level_name: get("level-name"),
            level_seed: get("level-seed"),
            level_type: get("level-type"),
            network_compression_threshold: parse_num!("network-compression-threshold"),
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
    }

    #[test]
    fn reads_overrides_and_rejects_garbage() {
        let props = Properties::parse("online-mode=false\nmax-players=5\ngamemode=creative\n");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        assert!(!parsed.online_mode);
        assert_eq!(parsed.max_players, 5);
        assert_eq!(parsed.game_mode, GameMode::Creative);

        let bad = Properties::parse("max-players=lots\n");
        assert!(ServerProperties::from_properties(&bad).is_err());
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
}
