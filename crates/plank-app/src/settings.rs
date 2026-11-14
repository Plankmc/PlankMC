//! Application settings (mapped from `server.properties` by the composition root).

use plank_types::{Difficulty, GameMode, TextComponent};

/// Everything the application needs to know about how the server is configured.
#[derive(Debug, Clone)]
pub struct ServerSettings {
    /// Message of the day shown in the server list.
    pub motd: TextComponent,
    /// Maximum number of players.
    pub max_players: u32,
    /// Whether players authenticate with Mojang.
    pub online_mode: bool,
    /// Whether the server enforces secure (signed) chat.
    pub enforce_secure_profile: bool,
    /// View distance in chunks.
    pub view_distance: u8,
    /// Simulation distance in chunks.
    pub simulation_distance: u8,
    /// Default game mode for new players.
    pub game_mode: GameMode,
    /// World difficulty.
    pub difficulty: Difficulty,
    /// Hardcore mode.
    pub hardcore: bool,
    /// World seed.
    pub seed: i64,
    /// Server icon as `data:image/png;base64,...`.
    pub favicon: Option<String>,
    /// Brand sent to clients (shown in the F3 screen).
    pub brand: String,
}

impl Default for ServerSettings {
    /// Vanilla's `server.properties` defaults.
    fn default() -> Self {
        Self {
            motd: TextComponent::text("A Minecraft Server"),
            max_players: 20,
            online_mode: true,
            enforce_secure_profile: true,
            view_distance: 10,
            simulation_distance: 10,
            game_mode: GameMode::Survival,
            difficulty: Difficulty::Easy,
            hardcore: false,
            seed: 0,
            favicon: None,
            brand: "Plank".to_owned(),
        }
    }
}
