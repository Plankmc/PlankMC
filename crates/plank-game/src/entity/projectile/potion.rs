//! Splash and lingering potions (M10b design B24, B25; PJ §1.8; X1 S11): the throwable tick,
//! water's dousing and extinguishing, effect application by distance, the level events (2002
//! or 2007 with the colour, 1053 or 1054), Paper's splash order, and the lingering potion's
//! cloud ([`crate::entity::cloud::spawn_from_potion`]).
//!
//! **Stub (W1a):** [`tick`] does nothing. PT (W2) fills it.

use crate::entity::players::PlayerPort;
use crate::world::BlockWorld;

/// One splash or lingering potion tick (`AbstractThrownPotion.tick` and `onHit`).
///
/// Stub (W1a): nothing; PT fills it.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let _ = (world, players, id);
}
