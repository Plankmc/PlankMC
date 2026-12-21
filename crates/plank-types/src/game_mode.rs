//! Game modes and difficulty.

/// A player's game mode. The discriminants are the protocol ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum GameMode {
    /// Survival mode (default).
    #[default]
    Survival = 0,
    /// Creative mode.
    Creative = 1,
    /// Adventure mode.
    Adventure = 2,
    /// Spectator mode.
    Spectator = 3,
}

impl GameMode {
    /// The protocol id.
    pub const fn id(self) -> u8 {
        self as u8
    }

    /// Looks up a game mode by protocol id.
    pub const fn from_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::Survival),
            1 => Some(Self::Creative),
            2 => Some(Self::Adventure),
            3 => Some(Self::Spectator),
            _ => None,
        }
    }

    /// Parses the lowercase name used in `server.properties` (`survival`, `creative`, ...).
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "survival" => Some(Self::Survival),
            "creative" => Some(Self::Creative),
            "adventure" => Some(Self::Adventure),
            "spectator" => Some(Self::Spectator),
            _ => None,
        }
    }

    /// The lowercase name used in `server.properties`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Survival => "survival",
            Self::Creative => "creative",
            Self::Adventure => "adventure",
            Self::Spectator => "spectator",
        }
    }
}

/// World difficulty. The discriminants are the protocol ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum Difficulty {
    /// Peaceful.
    Peaceful = 0,
    /// Easy (vanilla default).
    #[default]
    Easy = 1,
    /// Normal.
    Normal = 2,
    /// Hard.
    Hard = 3,
}

impl Difficulty {
    /// The protocol id.
    pub const fn id(self) -> u8 {
        self as u8
    }

    /// Looks up a difficulty by protocol id.
    pub const fn from_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::Peaceful),
            1 => Some(Self::Easy),
            2 => Some(Self::Normal),
            3 => Some(Self::Hard),
            _ => None,
        }
    }

    /// Parses the lowercase name used in `server.properties`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "peaceful" => Some(Self::Peaceful),
            "easy" => Some(Self::Easy),
            "normal" => Some(Self::Normal),
            "hard" => Some(Self::Hard),
            _ => None,
        }
    }

    /// The lowercase name used in `server.properties`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Peaceful => "peaceful",
            Self::Easy => "easy",
            Self::Normal => "normal",
            Self::Hard => "hard",
        }
    }
}
