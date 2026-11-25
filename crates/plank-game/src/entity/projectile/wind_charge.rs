//! Wind charges (M10b design B27; PJ §1.7; X1 S1, S7): inertia 1.0, the box offset, the
//! entity hit's `wind_charge` 1 then the burst, the block hit's burst at the hit point plus
//! 0.25 × the face normal, the burst above `max_y + 30`, and the burst itself (a TRIGGER
//! explosion of radius 1.2 with knockback × 1.22 and the gust visuals, B28).
//!
//! **Stubs (W1a):** [`tick`] and [`burst`] do nothing. PH (W2) fills them (WT's explosion
//! parameters carry the burst's fields).

use plank_types::Vec3;

use crate::entity::EntityRef;
use crate::entity::players::PlayerPort;
use crate::world::BlockWorld;

/// One wind charge tick (`AbstractWindCharge.tick` and `onHit`).
///
/// Stub (W1a): nothing; PH fills it.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let _ = (world, players, id);
}

/// `WindCharge.explode(pos)`: the TRIGGER explosion at `pos` with `source` the charge (its
/// owner the indirect source).
///
/// Stub (W1a): nothing; PH fills it.
pub fn burst(world: &mut dyn BlockWorld, pos: Vec3, source: Option<EntityRef>) {
    let _ = (world, pos, source);
}
