//! Ender pearls that belong to a player (M10b design B22; PJ §1.8; X1 S6): a player keeps the
//! ids of their pearls; saving the player writes `ender_pearls` (each the whole entity
//! compound with `Pos`, `Motion`, `Owner`, `LeftOwner` and Paper's keys) and
//! `ender_pearl_dimension`; quitting removes them from the level (`UNLOADED_WITH_PLAYER`, their
//! `remove_entities` before the player's); joining re-adds them at the same `Pos` and `Motion`
//! with a ticket.
//!
//! The quit path saves then removes them ([`ServerState::save_pearls`],
//! [`ServerState::remove_pearls`]) before the player leaves; the rolling and shutdown saves
//! save them first; the join re-adds them once the player is placed
//! ([`ServerState::load_pearls`]); the save document gets them from [`write_pearls`]; a live
//! pearl's ticket request reaches [`ServerState::pearl_ticket`].
//!
//! **Stubs (W1a):** nothing is saved, removed or re-added (a stored `ender_pearls` key round-trips
//! untouched through the player's document, as in M10). PP (W1b) fills them (with
//! `plank_game::entity::projectile::pearl::on_owner_quit` and `game/chunks/tickets.rs`).

use plank_nbt::Compound;
use plank_ports::ConnectionId;
use plank_types::ChunkPos;

use super::super::ServerState;

/// The pearls a player owns (B22).
#[derive(Debug, Clone, Default, PartialEq)]
pub(in crate::game) struct PlayerPearls {
    /// The entity ids of their live pearls.
    pub(in crate::game) ids: Vec<i32>,
    /// The pearls' saved compounds for the next save (`ender_pearls`), when taken.
    pub(in crate::game) saved: Option<Vec<Compound>>,
}

/// Writes the player's pearls into its save document `doc` (`ender_pearls`,
/// `ender_pearl_dimension`).
///
/// Stub (W1a): leaves `doc` as it is; PP fills it.
pub(in crate::game) fn write_pearls(pearls: &PlayerPearls, doc: &mut Compound) {
    let _ = (pearls, doc);
}

impl ServerState {
    /// Takes the saved form of `connection`'s live pearls from the store for the next save.
    ///
    /// Stub (W1a): nothing; PP fills it.
    pub(in crate::game) fn save_pearls(&mut self, connection: ConnectionId) {
        let _ = (connection, &self.players);
    }

    /// `connection` quits: their pearls leave the level (`UNLOADED_WITH_PLAYER`).
    ///
    /// Stub (W1a): nothing; PP fills it.
    pub(in crate::game) fn remove_pearls(&mut self, connection: ConnectionId) {
        let _ = (connection, &self.players);
    }

    /// `connection` joined: the pearls of their document come back at the same position and
    /// motion, with a ticket.
    ///
    /// Stub (W1a): nothing; PP fills it.
    pub(in crate::game) fn load_pearls(&mut self, connection: ConnectionId) {
        let _ = (connection, &self.players);
    }

    /// A live pearl of the player `owner` asks for an `ender_pearl` ticket at `chunk` (radius
    /// 2, 40-tick timeout; the entity outbox's `PearlTicket`).
    ///
    /// Stub (W1a): nothing; PP fills it.
    pub(in crate::game) fn pearl_ticket(&mut self, owner: u128, chunk: ChunkPos) {
        let _ = (owner, chunk, &self.players);
    }
}
