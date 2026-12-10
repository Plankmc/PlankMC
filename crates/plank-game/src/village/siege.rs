//! The village siege (M11e SK-W): `VillageSiege`'s state and constants, neutral until SP.
//!
//! The source ticks after dark while enemies may spawn: at the village-siege clock marker a
//! `nextInt(10) == 0` decides tonight's siege, a setup pass picks a non-spectator player in a
//! village (not in a biome without sieges) and up to ten angles, each with a spawn position
//! search of ten attempts; then 20 zombies spawn two ticks apart. The neutral state machine
//! below draws nothing and spawns nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `VillageSiege.State`: what tonight's siege is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SiegeState {
    /// A siege may activate tonight.
    #[default]
    CanActivate,
    /// A siege was selected and is setting up or spawning.
    Tonight,
    /// No siege tonight.
    Done,
}

impl SiegeState {
    /// The source's enum name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::CanActivate => "SIEGE_CAN_ACTIVATE",
            Self::Tonight => "SIEGE_TONIGHT",
            Self::Done => "SIEGE_DONE",
        }
    }
}

/// The one-in-ten chance of a siege at the clock marker.
pub const SIEGE_CHANCE: i32 = 10;
/// Zombies a setup siege spawns.
pub const ZOMBIES_TO_SPAWN: i32 = 20;
/// Ticks between two zombie spawns.
pub const SPAWN_INTERVAL: i32 = 2;
/// How many angles a setup tries from the player.
pub const SETUP_ATTEMPTS: i32 = 10;
/// How many positions each angle's spawn search tries.
pub const SPAWN_ATTEMPTS: i32 = 10;
/// The distance of the spawn centre from the player.
pub const SPAWN_DISTANCE: f32 = 32.0;
/// The x/z spread around the centre of each spawn attempt (`nextInt(16) - 8`).
pub const SPAWN_SPREAD: i32 = 8;

/// The siege's per-level state (the application's spawner owns it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Siege {
    /// Tonight's state.
    pub state: SiegeState,
    /// Whether the setup pass ran.
    pub has_setup: bool,
    /// Zombies left to spawn.
    pub zombies_to_spawn: i32,
    /// Ticks to the next spawn.
    pub next_spawn_time: i32,
    /// The spawn centre.
    pub spawn: BlockPos,
}

/// `VillageSiege.tick`: the zombies it spawned. Neutral: no draw, no spawn, no state change
/// until SP fills it.
pub fn siege_tick(world: &mut dyn BlockWorld, spawn_enemies: bool, siege: &mut Siege) -> i32 {
    let _ = (world, spawn_enemies, siege);
    0
}
