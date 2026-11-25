//! Snowballs, eggs and experience bottles (M10b design B20, B23; PJ §1.8): the throwable tick
//! ([`super::motion::throwable_step`], [`super::hit::single_entity_hit`]), the snowball's and
//! the egg's `thrown` damage 0 and entity event 3, the egg's rolls (no chicks: M11), the
//! experience bottle's 2002 and 1053 and its experience.
//!
//! **Stub (W1a):** [`tick`] does nothing. PT (W2) fills it.

use crate::entity::players::PlayerPort;
use crate::world::BlockWorld;

/// One snowball, egg or experience bottle tick (`ThrowableProjectile.tick` and the kind's
/// `onHit`).
///
/// Stub (W1a): nothing; PT fills it.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let _ = (world, players, id);
}
