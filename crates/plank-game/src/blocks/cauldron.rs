//! Cauldrons (design D18, D33; package DC in W2, CA in W3): filling by precipitation and the
//! fill by a dripping stalactite's scheduled tick.
//!
//! Precipitation (`CauldronBlock.handlePrecipitation`, `LayeredCauldronBlock.handlePrecipitation`)
//! draws one `nextFloat` from the level random first ([`should_handle_precipitation`]: below
//! 0.05 under rain, 0.1 under snow, never without precipitation):
//!
//! * an empty cauldron that passes becomes a water cauldron (rain) or a powder snow cauldron
//!   (snow), level 1, `setBlockAndUpdate`;
//! * a water cauldron under rain or a powder snow cauldron under snow that passes and is below
//!   level 3 gains a level (`setBlockAndUpdate`); the draw is made even when it is full or of
//!   the other kind;
//! * a lava cauldron does nothing and draws nothing.
//!
//! Paper's `CauldronLevelChangeEvent` is not modelled (D2); game events neither (M11).
//!
//! W0 stub: the stalactite's tick does nothing (package CA, W3).

use plank_types::BlockPos;

use crate::blocks::families::state::{default_of, get_int, with_int};
use crate::blocks::reactor::{CauldronKind, Reactor, reactor};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::precipitation::Precipitation;

/// The chance that rain fills an empty cauldron or raises a water cauldron's level per hit.
pub const RAIN_FILL_CHANCE: f32 = 0.05;

/// The chance that snow fills an empty cauldron or raises a powder snow cauldron's level per
/// hit.
pub const POWDER_SNOW_FILL_CHANCE: f32 = 0.1;

/// The level of a full layered cauldron.
pub const MAX_FILL_LEVEL: i32 = 3;

/// `CauldronBlock.shouldHandlePrecipitation`: one `nextFloat` of the level random below the
/// kind's chance; `false` without drawing for no precipitation.
pub fn should_handle_precipitation(world: &mut dyn BlockWorld, kind: Precipitation) -> bool {
    let chance = match kind {
        Precipitation::Rain => RAIN_FILL_CHANCE,
        Precipitation::Snow => POWDER_SNOW_FILL_CHANCE,
        Precipitation::None => return false,
    };
    world.context().random.next_float() < chance
}

/// `handlePrecipitation` of a cauldron; see the module documentation.
pub fn handle_precipitation(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    kind: Precipitation,
) {
    let Reactor::Cauldron(cauldron) = reactor(state) else {
        return;
    };
    let new_state = match cauldron {
        CauldronKind::Empty => {
            if !should_handle_precipitation(world, kind) {
                return;
            }
            let filled = match kind {
                Precipitation::Rain => default_of("minecraft:water_cauldron"),
                Precipitation::Snow => default_of("minecraft:powder_snow_cauldron"),
                Precipitation::None => None,
            };
            let Some(filled) = filled else {
                return;
            };
            filled
        }
        CauldronKind::Water | CauldronKind::PowderSnow => {
            let own = if cauldron == CauldronKind::Water {
                Precipitation::Rain
            } else {
                Precipitation::Snow
            };
            let level = get_int(state, "level").unwrap_or(MAX_FILL_LEVEL);
            if !should_handle_precipitation(world, kind) || level == MAX_FILL_LEVEL || kind != own {
                return;
            }
            with_int(state, "level", level + 1)
        }
        CauldronKind::Lava => return,
    };
    world.set_block_default(pos, new_state, UpdateFlags::ALL);
}

/// The scheduled tick (the drip of a stalactite above fills it). W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const C: BlockPos = BlockPos::new(8, 64, 8);

    /// Every cauldron kind under every precipitation, over many seeds: one draw against the
    /// kind's chance (none for lava or without precipitation), the fill only for an empty
    /// cauldron or a layered one of the matching kind below level 3.
    #[test]
    fn handle_precipitation_draws_then_fills() {
        let water = |level: i32| with_int(s("water_cauldron"), "level", level);
        let snow = |level: i32| with_int(s("powder_snow_cauldron"), "level", level);
        let cases = [
            (s("cauldron"), Precipitation::Rain, Some(water(1))),
            (s("cauldron"), Precipitation::Snow, Some(snow(1))),
            (s("cauldron"), Precipitation::None, None),
            (water(1), Precipitation::Rain, Some(water(2))),
            (water(2), Precipitation::Rain, Some(water(3))),
            (water(3), Precipitation::Rain, None),
            (water(1), Precipitation::Snow, None),
            (snow(1), Precipitation::Snow, Some(snow(2))),
            (snow(2), Precipitation::Snow, Some(snow(3))),
            (snow(3), Precipitation::Snow, None),
            (snow(2), Precipitation::Rain, None),
            (s("lava_cauldron"), Precipitation::Rain, None),
            (s("lava_cauldron"), Precipitation::Snow, None),
        ];
        for (state, kind, filled) in cases {
            let mut fills = 0;
            // Sequential seeds give `java.util.Random` nearly equal first floats: draw them.
            let mut seeds = LegacyRandom::new(1234);
            for _ in 0..400 {
                let seed = seeds.next_long();
                let mut world = MemoryWorld::new();
                world.put(C, state);
                world.context().random = LegacyRandom::new(seed);
                let mut replay = LegacyRandom::new(seed);
                let draws = kind != Precipitation::None && state != s("lava_cauldron");
                let passes = draws
                    && replay.next_float()
                        < if kind == Precipitation::Rain {
                            0.05
                        } else {
                            0.1
                        };
                handle_precipitation(&mut world, state, C, kind);
                assert_eq!(
                    world.context_ref().random,
                    replay,
                    "{state} {kind:?}: draws"
                );
                match filled {
                    Some(new) if passes => {
                        assert_eq!(world.state(C), new, "{state} {kind:?} seed {seed}");
                        assert_eq!(world.changed(), &[C], "flags 3 send it");
                        fills += 1;
                    }
                    _ => {
                        assert_eq!(world.state(C), state, "{state} {kind:?} seed {seed}");
                        assert!(world.changed().is_empty());
                    }
                }
            }
            if filled.is_some() {
                assert!(fills > 0, "{state} {kind:?} fills sometimes");
            }
        }
    }
}
