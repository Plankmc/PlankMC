//! The player living tick (M10 design D8, D33): the players' `commonTick` part at the start of
//! the entity phase, step 6b″ (per player in connection order: the living tick, food,
//! `set_health`, `set_experience`, the touch of items and orbs), and the player requests of
//! the entity outbox (hurt, push, ignite) applied in event order during the drains (D23).
//!
//! W0 stub: the skeleton runs and does nothing visible. PL (W2) fills it.

#![allow(
    clippy::unused_self,
    reason = "M10 W0 stubs: the bodies PL fills use the state"
)]

use plank_game::living::damage::DamageSource;
use plank_ports::ConnectionId;
use plank_types::Vec3;

use super::super::ServerState;

impl ServerState {
    /// D8 (a): every player's `commonTick` part (`invulnerable_time − 1`,
    /// `damage_cooldown − 1`), at the start of the entity phase.
    pub(in crate::game) fn players_common_tick(&mut self) {
        for player in self.players.values_mut() {
            plank_game::living::tick::common_tick(player.living_mut());
        }
    }

    /// Step 6b″ (D33): the living tick of every player in connection order, then the touch
    /// of items, orbs (one per tick) and, in M10b, arrows.
    pub(in crate::game) fn tick_players_living(&mut self) {
        let mut connections: Vec<ConnectionId> = self.players.keys().copied().collect();
        connections.sort_unstable();
        for connection in connections {
            // `Player.aiStep`: items (and arrows) are touched in the loop, orbs after it.
            self.touch_items(connection);
            self.touch_experience_orbs(connection);
        }
    }

    /// Runs the damage pipeline for the player with entity id `target` (an entity outbox
    /// `PlayerHurt`, `/damage`, `/kill`), sending its packets where vanilla does.
    pub(in crate::game) fn hurt_player(&mut self, target: i32, source: &DamageSource, amount: f32) {
        let _ = (target, source, amount);
    }

    /// `Entity.push` on the player with entity id `target` (explosions, pistons), with
    /// `hurtMarked`.
    pub(in crate::game) fn push_player(&mut self, target: i32, motion: Vec3) {
        let _ = (target, motion);
    }

    /// Sets the player with entity id `target` on fire for `ticks`.
    pub(in crate::game) fn ignite_player(&mut self, target: i32, ticks: i32) {
        let _ = (target, ticks);
    }
}
