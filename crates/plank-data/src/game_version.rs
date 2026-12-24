//! The Minecraft versions one Plank build can serve.
//!
//! The engine keeps one canonical table set (ADR 0030, amendment A1); a [`GameVersion`] names
//! the mode a server runs in: the data version, the tables and the protocols a session may
//! speak. 26.3 is served through the translation tables at the protocol boundary, so the enum
//! carries only the version facts the handshake, the status and the world guard need.
//!
//! A mode can serve more than one release of the same family. The 26.4 mode is one engine
//! whose canonical release is 26.4.1; it accepts both release names in the configuration and
//! clients of both protocols (778 for 26.4, 779 for 26.4.1). The *family key* ([`GameVersion::family`])
//! selects the tables and the `data/<family>` directory and never changes inside a family; the
//! *release name* ([`GameVersion::release_name`]) is what is shown to people and what names the
//! official server jar.

use std::fmt;
use std::str::FromStr;

/// A Minecraft mode Plank can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum GameVersion {
    /// Minecraft 26.3 (protocol 777, data version 5023).
    #[default]
    V26_3,
    /// Minecraft 26.4 and 26.4.1 (protocols 778 and 779), canonical release 26.4.1 (data
    /// version 5141).
    V26_4,
}

/// Every mode this build can serve, oldest first.
pub const ALL: [GameVersion; 2] = [GameVersion::V26_3, GameVersion::V26_4];

/// Every release name this build accepts in the configuration, oldest first.
pub const ALL_NAMES: [&str; 3] = ["26.3", "26.4", "26.4.1"];

/// The version used when none is configured.
pub const DEFAULT: GameVersion = GameVersion::V26_3;

/// The first protocol that sends the set game rule packet's rule as a registry id (26.4.1).
pub const GAME_RULE_BY_ID_PROTOCOL: i32 = 779;

impl GameVersion {
    /// The family key: selects the tables and the `data/<family>` directory (`26.3`, `26.4`).
    /// Two releases of one family share it.
    pub const fn family(self) -> &'static str {
        match self {
            Self::V26_3 => "26.3",
            Self::V26_4 => "26.4",
        }
    }

    /// The canonical release name: what the status response, messages and the stored world
    /// version show, and the id of the official server jar (`26.3`, `26.4.1`).
    pub const fn release_name(self) -> &'static str {
        match self {
            Self::V26_3 => "26.3",
            Self::V26_4 => "26.4.1",
        }
    }

    /// Every release name that selects this mode in the configuration.
    pub const fn accepted_names(self) -> &'static [&'static str] {
        match self {
            Self::V26_3 => &["26.3"],
            Self::V26_4 => &["26.4", "26.4.1"],
        }
    }

    /// The network protocol of the canonical release.
    pub const fn protocol(self) -> i32 {
        match self {
            Self::V26_3 => 777,
            Self::V26_4 => 779,
        }
    }

    /// Every protocol a client may join with in this mode.
    pub const fn accepted_protocols(self) -> &'static [i32] {
        match self {
            Self::V26_3 => &[777],
            Self::V26_4 => &[778, 779],
        }
    }

    /// Whether a client with `protocol` may join in this mode.
    pub fn accepts_protocol(self, protocol: i32) -> bool {
        self.accepted_protocols().contains(&protocol)
    }

    /// The release name of the client with `protocol` in this mode (`26.4` for 778), `None`
    /// when the mode does not accept it.
    pub fn release_of_protocol(self, protocol: i32) -> Option<&'static str> {
        match (self, protocol) {
            (Self::V26_3, 777) => Some("26.3"),
            (Self::V26_4, 778) => Some("26.4"),
            (Self::V26_4, 779) => Some("26.4.1"),
            _ => None,
        }
    }

    /// The world data version (`DataVersion` in saves) the mode writes.
    pub const fn data_version(self) -> i32 {
        match self {
            Self::V26_3 => 5023,
            Self::V26_4 => 5141,
        }
    }

    /// Parses a release name (`26.3`, `26.4`, `26.4.1`) into the mode that serves it.
    pub fn parse(text: &str) -> Option<Self> {
        ALL.into_iter()
            .find(|version| version.accepted_names().contains(&text))
    }

    /// The mode that stores `data_version`, if this build supports it.
    pub fn from_data_version(data_version: i32) -> Option<Self> {
        ALL.into_iter()
            .find(|version| version.data_version() == data_version)
    }

    /// Whether this version is `other` or newer.
    pub fn at_least(self, other: Self) -> bool {
        self >= other
    }
}

/// The facts `version.json` records for one release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionFacts {
    /// The release identifier (`id`).
    pub id: &'static str,
    /// The release name (`name`).
    pub name: &'static str,
    /// World data version (`world_version`).
    pub data_version: i32,
    /// Network protocol version (`protocol_version`).
    pub protocol: i32,
    /// Data pack format `(major, minor)`.
    pub data_pack_version: (i32, i32),
    /// Resource pack format `(major, minor)`.
    pub resource_pack_version: (i32, i32),
    /// Build time as the ISO-8601 instant in `version.json`.
    pub build_time: &'static str,
    /// Version series identifier (`series_id`).
    pub series: &'static str,
    /// Whether the release is stable.
    pub stable: bool,
}

impl GameVersion {
    /// The facts `data/<family>/version.json` records, those of the canonical release.
    pub const fn facts(self) -> VersionFacts {
        match self {
            Self::V26_3 => VersionFacts {
                id: "26.3",
                name: "26.3",
                data_version: 5023,
                protocol: 777,
                data_pack_version: (121, 0),
                resource_pack_version: (97, 1),
                build_time: "2026-09-15T11:20:48+00:00",
                series: "main",
                stable: true,
            },
            Self::V26_4 => VersionFacts {
                id: "26.4.1",
                name: "26.4.1",
                data_version: 5141,
                protocol: 779,
                data_pack_version: (129, 0),
                resource_pack_version: (104, 0),
                build_time: "2026-12-17T14:34:37+00:00",
                series: "main",
                stable: true,
            },
        }
    }
}

impl fmt::Display for GameVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.release_name())
    }
}

/// A release name that names no supported version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownGameVersion(pub String);

impl fmt::Display for UnknownGameVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let supported = ALL_NAMES.join(", ");
        write!(
            f,
            "unknown game version {:?} (supported: {supported})",
            self.0
        )
    }
}

impl std::error::Error for UnknownGameVersion {}

impl FromStr for GameVersion {
    type Err = UnknownGameVersion;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text).ok_or_else(|| UnknownGameVersion(text.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_facts_match_the_releases() {
        assert_eq!(GameVersion::V26_3.family(), "26.3");
        assert_eq!(GameVersion::V26_3.release_name(), "26.3");
        assert_eq!(GameVersion::V26_3.protocol(), 777);
        assert_eq!(GameVersion::V26_3.data_version(), 5023);
        // The 26.4 mode keeps its family key and runs the 26.4.1 release.
        assert_eq!(GameVersion::V26_4.family(), "26.4");
        assert_eq!(GameVersion::V26_4.release_name(), "26.4.1");
        assert_eq!(GameVersion::V26_4.protocol(), 779);
        assert_eq!(GameVersion::V26_4.data_version(), 5141);
        // 26.4 is the newer mode.
        assert!(GameVersion::V26_4.at_least(GameVersion::V26_3));
        assert!(GameVersion::V26_3.at_least(GameVersion::V26_3));
        assert!(!GameVersion::V26_3.at_least(GameVersion::V26_4));
    }

    #[test]
    fn version_facts_agree_with_the_version_constants() {
        for version in ALL {
            let facts = version.facts();
            assert_eq!(facts.id, version.release_name());
            assert_eq!(facts.name, version.release_name());
            assert_eq!(facts.data_version, version.data_version());
            assert_eq!(facts.protocol, version.protocol());
        }
    }

    #[test]
    fn both_names_of_the_26_4_mode_parse_to_one_mode() {
        assert_eq!(GameVersion::parse("26.4"), Some(GameVersion::V26_4));
        assert_eq!(GameVersion::parse("26.4.1"), Some(GameVersion::V26_4));
        assert_eq!("26.4.1".parse(), Ok(GameVersion::V26_4));
        assert_eq!(GameVersion::parse("26.3"), Some(GameVersion::V26_3));
        // Names that are neither listed release nor a neighbour.
        for name in ["26.3.1", "26.4.2", "26.5", "1.21", "", "26.4.1 ", "V26_4"] {
            assert_eq!(GameVersion::parse(name), None, "{name:?}");
        }
        // Every accepted name belongs to exactly one mode, and the list names them all.
        let accepted: Vec<&str> = ALL
            .into_iter()
            .flat_map(|version| version.accepted_names().iter().copied())
            .collect();
        assert_eq!(accepted, ALL_NAMES);
        // The error lists all three.
        let message = "26.5".parse::<GameVersion>().unwrap_err().to_string();
        assert!(message.contains("26.3, 26.4, 26.4.1"), "{message}");
    }

    #[test]
    fn each_mode_accepts_its_protocols_and_refuses_the_neighbours() {
        for (version, accepted) in [
            (GameVersion::V26_3, vec![777]),
            (GameVersion::V26_4, vec![778, 779]),
        ] {
            assert_eq!(version.accepted_protocols(), accepted);
            assert!(version.accepted_protocols().contains(&version.protocol()));
            for protocol in 770..790 {
                assert_eq!(
                    version.accepts_protocol(protocol),
                    accepted.contains(&protocol),
                    "{version} {protocol}"
                );
            }
        }
        assert_eq!(GameVersion::V26_4.release_of_protocol(778), Some("26.4"));
        assert_eq!(GameVersion::V26_4.release_of_protocol(779), Some("26.4.1"));
        assert_eq!(GameVersion::V26_4.release_of_protocol(777), None);
        assert_eq!(GameVersion::V26_4.release_of_protocol(780), None);
        assert_eq!(GameVersion::V26_3.release_of_protocol(778), None);
    }

    #[test]
    fn names_round_trip_and_unknown_names_fail() {
        for version in ALL {
            assert_eq!(GameVersion::parse(version.release_name()), Some(version));
            assert_eq!(GameVersion::parse(version.family()), Some(version));
            assert_eq!(version.to_string(), version.release_name());
            assert_eq!(version.release_name().parse(), Ok(version));
        }
        assert_eq!(
            GameVersion::from_data_version(5141),
            Some(GameVersion::V26_4)
        );
        assert_eq!(GameVersion::from_data_version(5136), None);
        assert!("26.5".parse::<GameVersion>().is_err());
    }

    #[test]
    fn default_is_26_3() {
        assert_eq!(GameVersion::default(), GameVersion::V26_3);
        assert_eq!(DEFAULT, GameVersion::V26_3);
        assert_eq!(ALL, [GameVersion::V26_3, GameVersion::V26_4]);
    }
}
