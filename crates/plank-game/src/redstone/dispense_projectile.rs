//! Dispensers shooting projectiles (M10b design B37; PJ §1.11; X1 S15):
//! `ProjectileDispenseBehavior` for the 13 projectile items (arrow, tipped and spectral arrows,
//! snowball, the three eggs, experience bottle, splash and lingering potions, firework
//! rocket, fire charge, wind charge): the projectile at the item's position with its power and
//! uncertainty (fire and wind charges: a level-random direction), no owner, one item used,
//! then level event 1002 (1004 fireworks, 1018 fire charges, 1051 wind charges) and 2000 with
//! the facing.
//!
//! **Stub (W1a):** [`dispense`] dispenses nothing and the item stays (M10's inert behaviour).
//! PB (W2) fills it.

use plank_items::ItemStack;
use plank_types::BlockPos;

use crate::world::{BlockWorld, Direction};

/// `ProjectileDispenseBehavior.dispense` from the dispenser at `pos` facing `facing` with
/// `stack` (the chosen slot's stack, shrunk in place): the projectile, the item used, the level
/// events. Returns whether it dispensed (the caller then stores `stack` back into the slot);
/// `false` leaves everything as it was, with no level event.
///
/// Stub (W1a): `false`; PB fills it.
pub fn dispense(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    facing: Direction,
    stack: &mut ItemStack,
) -> bool {
    let _ = (world, pos, facing, stack);
    false
}
