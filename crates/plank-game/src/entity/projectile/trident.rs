//! Thrown tridents (M10b design B19; PJ §1.6; X1 S14): the arrow tick with the trident's
//! damage (8.0 plus Impaling), the REVERSE deflection with powers (0.02, 0.2, 0.02) off a
//! victim, `dealt_damage`, Loyalty's return and its sound, and the owner-only pickup of a
//! returning trident.
//!
//! **Stub (W1a):** [`tick`] does nothing. PA (W2) fills it.

use crate::entity::players::PlayerPort;
use crate::world::BlockWorld;

/// One trident tick (`ThrownTrident.tick`, then the arrow tick).
///
/// Stub (W1a): nothing; PA fills it.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let _ = (world, players, id);
}
