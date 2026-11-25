//! The application's player port (M10b design B9): what the domain entity phase's projectile
//! ticks read about the players and ask of them at once
//! ([`plank_game::entity::players::PlayerPort`]).
//!
//! The entity phase lends the level's blocks and this port side by side
//! ([`ServerState::entity_phase_parts`]): the port borrows the players, the trackers and the
//! entity state, the world borrows the chunks and the block changes. The port's rule (B9):
//! before a hurt or a change it **drains the entity outbox** of the world it is given, so the
//! packets interleave in vanilla's order (X1 S4: `damage_event`, the hurt sound,
//! `game_event 6`, `entity.arrow.hit`, `remove_entities`).
//!
//! **Stubs (W1a):** [`GamePlayers`] knows no player, refuses every hurt and drops every change
//! (no M10 rule calls it). PX (W1b) fills it (and may add borrows to the split).

use plank_game::entity::players::{PlayerChange, PlayerHit, PlayerLiving, PlayerPort};
use plank_game::living::damage::HurtOutcome;
use plank_game::world::BlockWorld;
use plank_ports::ConnectionId;
use rustc_hash::FxHashMap;

use super::super::ServerState;
use super::super::block_world::LevelBlocks;
use super::super::player::Player;
use super::super::tracking::Tracking;
use super::Entities;

/// The players as the entity phase's port (B9); see the module documentation.
pub(crate) struct GamePlayers<'a> {
    /// The players.
    pub(crate) players: &'a mut FxHashMap<ConnectionId, Player>,
    /// The trackers (the packets of a hurt).
    pub(crate) tracking: &'a mut Tracking,
    /// The application's entity state (the explosion knockback memory, ...).
    pub(crate) entities: &'a mut Entities,
}

impl PlayerPort for GamePlayers<'_> {
    /// Stub (W1a): no player; PX fills it.
    fn living(&self, player: i32) -> Option<PlayerLiving> {
        let _ = (player, &self.players, &self.tracking, &self.entities);
        None
    }

    /// Stub (W1a): refused; PX fills it (drain the outbox first, then the pipeline).
    fn hurt(&mut self, world: &mut dyn BlockWorld, player: i32, hit: &PlayerHit) -> HurtOutcome {
        let _ = (world, player, hit);
        HurtOutcome::default()
    }

    /// Stub (W1a): dropped; PX fills it (drain the outbox first, then the change).
    fn apply(&mut self, world: &mut dyn BlockWorld, player: i32, change: PlayerChange) {
        let _ = (world, player, change);
    }
}

impl ServerState {
    /// The level's blocks and the player port side by side for the entity phase (B9): the
    /// same world [`ServerState::level_blocks`] builds (rules, difficulty, viewers and the
    /// players' facts refreshed) and a [`GamePlayers`] over the disjoint fields.
    pub(in crate::game) fn entity_phase_parts(&mut self) -> (LevelBlocks<'_>, GamePlayers<'_>) {
        let inputs = self.level_inputs();
        let world = LevelBlocks::new(
            &mut self.world.chunks,
            &mut self.block_changes,
            inputs.game_time,
            inputs.obstacles,
        )
        .with_viewers(inputs.viewers)
        .with_players(inputs.players);
        let players = GamePlayers {
            players: &mut self.players,
            tracking: &mut self.tracking,
            entities: &mut self.entities,
        };
        (world, players)
    }
}
