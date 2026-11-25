//! Small and large fireballs (M10b design B26; PJ §1.7): the hurting-projectile tick
//! ([`super::motion::hurting_step`], the discard when the owner is removed or the chunk is not
//! loaded, burning), the small fireball's ignition and fire placement, the large fireball's
//! explosion with the mob rules.
//!
//! **Stub (W1a):** [`tick`] does nothing. PH (W2) fills it.

use crate::entity::players::PlayerPort;
use crate::world::BlockWorld;

/// One small or large fireball tick (`AbstractHurtingProjectile.tick` and the kind's
/// `onHit`).
///
/// Stub (W1a): nothing; PH fills it.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let _ = (world, players, id);
}
