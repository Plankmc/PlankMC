//! The blocks' projectile reactions (M10b design B38, B38a; PJ §1.12; X1 S8): target blocks
//! (power from the hit point, held 20 ticks for arrows and 8 for the rest), TNT primed by a
//! burning projectile, campfires, candles and candle cakes lit, chorus flowers and decorated
//! pots broken (`may_interact` and `may_break`), pointed dripstone broken by a fast trident,
//! bells rung from the hit face, the amethyst family's chime and big dripleaf's full tilt.
//!
//! [`crate::blocks::families::FamiliesBehaviour`] routes `on_projectile_hit` of those blocks
//! here (the routing is [`reacts`]).
//!
//! **Stub (W1a):** [`on_projectile_hit`] does nothing. PB (W2) fills it.

use super::ProjectileFacts;
use crate::interaction::place_context::Hit;
use crate::world::BlockWorld;

/// Whether the block of `state` reacts to projectiles (B38): target, TNT, campfires, candles,
/// candle cakes, chorus flowers, decorated pots, pointed dripstone, bells, the amethyst family
/// (blocks, budding, buds, clusters) and big dripleaf.
pub fn reacts(state: u16) -> bool {
    let name = plank_data::blocks::block_of_state(state).map_or("", |block| block.name);
    matches!(
        name,
        "minecraft:target"
            | "minecraft:tnt"
            | "minecraft:campfire"
            | "minecraft:soul_campfire"
            | "minecraft:chorus_flower"
            | "minecraft:decorated_pot"
            | "minecraft:pointed_dripstone"
            | "minecraft:bell"
            | "minecraft:amethyst_block"
            | "minecraft:budding_amethyst"
            | "minecraft:amethyst_cluster"
            | "minecraft:large_amethyst_bud"
            | "minecraft:medium_amethyst_bud"
            | "minecraft:small_amethyst_bud"
            | "minecraft:big_dripleaf"
    ) || name.ends_with("candle")
        || name.ends_with("candle_cake")
}

/// `onProjectileHit` of the reacting blocks (B38), dispatched on the block of `state`.
///
/// Stub (W1a): nothing; PB fills it.
pub fn on_projectile_hit(
    world: &mut dyn BlockWorld,
    state: u16,
    hit: &Hit,
    projectile: &ProjectileFacts,
) {
    let _ = (world, state, hit, projectile);
}
