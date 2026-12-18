//! The Minecraft versions one Plank build can serve.
//!
//! The engine keeps one canonical table set (ADR 0030, amendment A1); a [`GameVersion`] names
//! the protocol, data version and tables a session speaks. 26.3 is served through the
//! translation tables at the protocol boundary, so the enum carries only the version facts the
//! handshake, the status and the world guard need.

use std::fmt;
use std::str::FromStr;

/// A Minecraft release Plank can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum GameVersion {
    /// Minecraft 26.3 (protocol 777, data version 5023).
    #[default]
    V26_3,
    /// Minecraft 26.4 (protocol 778, data version 5136).
    V26_4,
}

/// Every version this build can serve, oldest first.
pub const ALL: [GameVersion; 2] = [GameVersion::V26_3, GameVersion::V26_4];

/// The version used when none is configured.
pub const DEFAULT: GameVersion = GameVersion::V26_3;

impl GameVersion {
    /// The network protocol version.
    pub const fn protocol(self) -> i32 {
        match self {
            Self::V26_3 => 777,
            Self::V26_4 => 778,
        }
    }

    /// The world data version (`DataVersion` in saves).
    pub const fn data_version(self) -> i32 {
        match self {
            Self::V26_3 => 5023,
            Self::V26_4 => 5136,
        }
    }

    /// The release name, as written in configuration and in the status response.
    pub const fn name(self) -> &'static str {
        match self {
            Self::V26_3 => "26.3",
            Self::V26_4 => "26.4",
        }
    }

    /// Parses a release name (`26.3`, `26.4`).
    pub fn parse(text: &str) -> Option<Self> {
        ALL.into_iter().find(|version| version.name() == text)
    }

    /// The version that stores `data_version`, if this build supports it.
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
    /// The facts `data/<version>/version.json` records.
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
                id: "26.4",
                name: "26.4",
                data_version: 5136,
                protocol: 778,
                data_pack_version: (129, 0),
                resource_pack_version: (104, 0),
                build_time: "2026-12-08T09:53:28+00:00",
                series: "main",
                stable: true,
            },
        }
    }
}

impl fmt::Display for GameVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A release name that names no supported version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownGameVersion(pub String);

impl fmt::Display for UnknownGameVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let supported = ALL.map(GameVersion::name).join(", ");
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
        assert_eq!(GameVersion::V26_3.name(), "26.3");
        assert_eq!(GameVersion::V26_3.protocol(), 777);
        assert_eq!(GameVersion::V26_3.data_version(), 5023);
        assert_eq!(GameVersion::V26_4.name(), "26.4");
        assert_eq!(GameVersion::V26_4.protocol(), 778);
        assert_eq!(GameVersion::V26_4.data_version(), 5136);
        // 26.4 is the newer release.
        assert!(GameVersion::V26_4.at_least(GameVersion::V26_3));
        assert!(GameVersion::V26_3.at_least(GameVersion::V26_3));
        assert!(!GameVersion::V26_3.at_least(GameVersion::V26_4));
    }

    #[test]
    fn version_facts_agree_with_the_version_constants() {
        for version in ALL {
            let facts = version.facts();
            assert_eq!(facts.id, version.name());
            assert_eq!(facts.name, version.name());
            assert_eq!(facts.data_version, version.data_version());
            assert_eq!(facts.protocol, version.protocol());
        }
    }

    #[test]
    fn names_round_trip_and_unknown_names_fail() {
        for version in ALL {
            assert_eq!(GameVersion::parse(version.name()), Some(version));
            assert_eq!(version.to_string(), version.name());
            assert_eq!(version.name().parse(), Ok(version));
        }
        assert_eq!(GameVersion::parse("26.5"), None);
        assert_eq!(GameVersion::parse("1.21"), None);
        assert!("26.5".parse::<GameVersion>().is_err());
    }

    #[test]
    fn default_is_26_3() {
        assert_eq!(GameVersion::default(), GameVersion::V26_3);
        assert_eq!(DEFAULT, GameVersion::V26_3);
        assert_eq!(ALL, [GameVersion::V26_3, GameVersion::V26_4]);
    }
}
