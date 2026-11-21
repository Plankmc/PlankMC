//! Environment attributes (M9b design D6): `gameplay/sky_light_level`, `visual/sun_angle`,
//! `gameplay/eyeblossom_open`, `gameplay/turtle_egg_hatch_chance`,
//! `gameplay/increased_fire_burnout`, and the existing `gameplay/fast_lava` and
//! `gameplay/water_evaporates`, evaluated in vanilla's layer order
//! (`EnvironmentAttributeSystem`): the attribute's default, the dimension's constant map, the
//! biome at the position, the dimension's timelines and the weather.
//!
//! W0 stub: the per-position reads answer the attributes' defaults; package TS fills them.

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `gameplay/increased_fire_burnout` at `pos` (a biome attribute in 26.3): fire burns out its
/// neighbours faster (D20). W0 stub: the default, `false`.
pub fn increased_fire_burnout(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let _ = (world, pos);
    false
}
