//! Ender pearls (M10b design B21, B22; PJ §1.8; X1 S6): the vanish rule, the throwable tick,
//! the owner's teleport to the pearl's start-of-tick position with 5 `ender_pearl` damage and
//! the teleport sound, the `ender_pearl` ticket requests and the pearls that leave with their
//! owner.
//!
//! **Stubs (W1a):** [`tick`] does nothing; [`on_owner_quit`] removes nothing. PT (W2) fills
//! [`tick`]; PP (W1b) fills [`on_owner_quit`] (the player file side is `plank-app`'s
//! `game/player/pearls.rs`).

use plank_nbt::Compound;

use crate::entity::players::PlayerPort;
use crate::world::BlockWorld;

/// One ender pearl tick (`ThrownEnderpearl.tick` and `onHit`, B21).
///
/// Stub (W1a): nothing; PT fills it.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let _ = (world, players, id);
}

/// The owner `owner` (a player's UUID) quits (B22): every live ender pearl it owns leaves the
/// level (`UNLOADED_WITH_PLAYER`, its `remove_entities` queued before the player's), and its
/// saved compound (the whole entity with `Pos`, `Motion`, `Owner`, `LeftOwner`, Paper's keys)
/// is returned, in entity id order, for the player file's `ender_pearls`.
///
/// Stub (W1a): removes nothing, returns nothing; PP fills it.
pub fn on_owner_quit(world: &mut dyn BlockWorld, owner: u128) -> Vec<Compound> {
    let _ = (world, owner);
    Vec::new()
}
