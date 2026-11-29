//! Changing level (M12): vanilla's `ServerPlayer.teleport(TeleportTransition)` with Paper's
//! changes, the API cross-level `/tp` and the portals call.
//!
//! [`ServerState::change_level`] moves a player to a [`LevelTransition`]'s level, position and
//! angles. A transition into the player's own level is a plain teleport.

// The first commit publishes the API; the implementation follows.
#![allow(
    dead_code,
    clippy::unused_self,
    reason = "M12 T2: the API C2 and Q2 call"
)]

use plank_ports::{ConnectionId, LevelId};
use plank_types::Vec3;

use super::super::ServerState;
use super::Player;

/// What runs once the player has arrived (vanilla's `PostTeleportTransition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AfterTransition {
    /// `DO_NOTHING`.
    #[default]
    Nothing,
    /// `PLAY_PORTAL_SOUND`: level event 1032 to the player.
    PortalSound,
    /// `PLACE_PORTAL_TICKET`: a portal ticket around the arrival block.
    PortalTicket,
    /// `PLAY_PORTAL_SOUND.then(PLACE_PORTAL_TICKET)`.
    PortalSoundAndTicket,
}

/// Where a player goes (vanilla's `TeleportTransition`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LevelTransition {
    /// The destination level.
    pub level: LevelId,
    /// The position, or for each axis in `relatives` the offset from the player's own.
    pub pos: Vec3,
    /// The motion the player arrives with (`deltaMovement`).
    pub motion: Vec3,
    /// The yaw, or its offset when `relatives` has `Y_ROT`.
    pub yaw: f32,
    /// The pitch, or its offset when `relatives` has `X_ROT`.
    pub pitch: f32,
    /// The `player_position` relative flags (`plank_protocol::packets::play::relative`).
    pub relatives: i32,
    /// The configured respawn block was missing (`game_event` 0 first).
    pub missing_respawn_block: bool,
    /// What runs on arrival.
    pub after: AfterTransition,
}

impl LevelTransition {
    /// An absolute transition to `pos` in `level` with the given angles, no motion and
    /// nothing after.
    pub(crate) fn new(level: LevelId, pos: Vec3, yaw: f32, pitch: f32) -> Self {
        Self {
            level,
            pos,
            motion: Vec3::new(0.0, 0.0, 0.0),
            yaw,
            pitch,
            relatives: 0,
            missing_respawn_block: false,
            after: AfterTransition::Nothing,
        }
    }

    /// The same transition with `relatives` flags.
    #[must_use]
    pub(crate) fn with_relatives(mut self, relatives: i32) -> Self {
        self.relatives = relatives;
        self
    }

    /// The same transition arriving with `motion`.
    #[must_use]
    pub(crate) fn with_motion(mut self, motion: Vec3) -> Self {
        self.motion = motion;
        self
    }

    /// The same transition with `after` on arrival.
    #[must_use]
    pub(crate) fn with_after(mut self, after: AfterTransition) -> Self {
        self.after = after;
        self
    }
}

/// What [`ServerState::change_level`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LevelChange {
    /// The player is in the destination level.
    Moved,
    /// The destination is the player's level: a plain teleport.
    SameLevel,
    /// Called while the game works on one level with the others' players set aside (a level
    /// tick or a player's world packet): the change runs when that work ends, in this tick.
    Queued,
    /// No such player, a dead player, or a level that is not loaded.
    Refused,
}

impl ServerState {
    /// `ServerPlayer.teleport(transition)` for the player on `connection`; see the module
    /// documentation.
    pub(crate) fn change_level(
        &mut self,
        connection: ConnectionId,
        transition: LevelTransition,
    ) -> LevelChange {
        let _ = (connection, transition);
        LevelChange::Refused
    }
}

impl Player {
    /// Puts the player in `level` (`setServerLevel`).
    pub(in crate::game) fn set_level(&mut self, level: LevelId) {
        self.level = level;
    }
}
