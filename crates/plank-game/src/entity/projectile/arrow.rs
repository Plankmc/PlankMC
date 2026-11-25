//! Arrows and spectral arrows (M10b design B15–B18; PJ §1.5; X1 S1, S3, S4): the arrow tick
//! (ground, despawn with Paper's rules, flight through [`super::motion::arrow_step`] and the
//! hits of [`super::hit::many_entity_hits`]), hits on players through the [`PlayerPort`],
//! piercing, the bounce of a refused hurt, tipped and spectral effects, and the pickup of B17.
//!
//! **Stubs (W1a):** [`tick`] does nothing (the arrow stays where it is); [`player_touch`] picks
//! nothing up. PA (W2) fills them; the trident shares the arrow part ([`super::trident`]).

use crate::entity::item::PickupTarget;
use crate::entity::players::PlayerPort;
use crate::world::BlockWorld;

/// The player touching an arrow (B17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArrowCollector {
    /// The player's entity id.
    pub entity_id: i32,
    /// The player's UUID (only the owner picks up a no-physics trident).
    pub uuid: u128,
    /// `hasInfiniteMaterials` (`CREATIVE_ONLY` pickups).
    pub infinite_materials: bool,
}

/// One arrow or spectral arrow tick (B15, `AbstractArrow.tick` with Paper's despawn rules).
///
/// Stub (W1a): nothing; PA fills it.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let _ = (world, players, id);
}

/// `AbstractArrow.playerTouch` (B17), from the player living tick's touch after items and
/// orbs (the application's `touch_projectiles`): in ground or no-physics, `shake ≤ 0`, the
/// pickup rule (`ALLOWED` adds the stack when it fits wholly; `CREATIVE_ONLY` only for infinite
/// materials, adding nothing; `DISALLOWED` never; a no-physics trident only for its owner).
/// Returns the count `take_item_entity` reports (1) when picked up; the arrow is then
/// discarded (`remove_entities` after the `take_item_entity`).
///
/// Stub (W1a): `None`; PA fills it.
pub fn player_touch(
    world: &mut dyn BlockWorld,
    arrow: i32,
    collector: &ArrowCollector,
    inventory: &mut dyn PickupTarget,
) -> Option<i32> {
    let _ = (world, arrow, collector, inventory);
    None
}
