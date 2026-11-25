//! Firework rockets (M10b design B30; PJ §1.9; X1 S1, S9, S10): the flight
//! ([`super::motion::firework_step`] and `move(SELF)`), the launch sound on the first tick,
//! the explosion (entity event 17, the damage to living entities within 5 blocks seen by one of
//! two clips, the full amount to an attached holder) and rockets attached to gliding players.
//!
//! **Stubs (W1a):** [`tick`] and [`explode`] do nothing; [`spawn_attached`] spawns nothing.
//! PH (W2) fills them.

use plank_items::ItemStack;

use crate::entity::players::PlayerPort;
use crate::world::BlockWorld;

/// One firework rocket tick (`FireworkRocketEntity.tick`).
///
/// Stub (W1a): nothing; PH fills it.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let _ = (world, players, id);
}

/// `FireworkRocketEntity.explode` of rocket `id`: entity event 17, the explosion damage, then
/// the discard.
///
/// Stub (W1a): nothing; PH fills it.
pub fn explode(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let _ = (world, players, id);
}

/// A rocket used by a gliding player (`FireworkRocketItem.use` while fall flying): a rocket
/// made from `stack`, attached to the player `holder` (entity id; UUID `owner`), spawned;
/// returns its entity id.
///
/// Stub (W1a): `None`, nothing spawned; PH fills it.
pub fn spawn_attached(
    world: &mut dyn BlockWorld,
    holder: i32,
    owner: u128,
    stack: &ItemStack,
) -> Option<i32> {
    let _ = (world, holder, owner, stack);
    None
}
