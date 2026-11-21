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
//! The drip (`AbstractCauldronBlock.tick`, D33): a dripping stalactite schedules a block tick
//! of the cauldron's block at 50 + the fall distance ([`crate::blocks::dripstone`]). The tick
//! looks for the first free-hanging stalactite tip within 10 above, through blocks a drip
//! passes, and the fluid above that stalactite's root; a cauldron that can take it
//! ([`can_receive_drip`]: an empty one any fluid, a water cauldron water) receives it:
//!
//! * an empty cauldron becomes a water cauldron of level 1 (level event 1047) or a lava
//!   cauldron (level event 1046);
//! * a water cauldron below level 3 gains a level (level event 1047); a full one stays;
//!
//! written with `setBlockAndUpdate`. The tick runs only while the block is still the one it
//! was scheduled for (a cauldron filled by rain meanwhile ignores it).
//!
//! Paper's `CauldronLevelChangeEvent` is not modelled (D2); game events neither (M11).

use plank_types::BlockPos;

use crate::blocks::dripstone::{self, DripFluid};
use crate::blocks::families::state::{default_of, get_int, with_int};
use crate::blocks::reactor::{CauldronKind, Reactor, reactor};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::precipitation::Precipitation;

/// Level event of water dripping into a cauldron (`SOUND_DRIP_WATER_INTO_CAULDRON`).
pub const LEVEL_EVENT_DRIP_WATER: i32 = 1047;

/// Level event of lava dripping into a cauldron (`SOUND_DRIP_LAVA_INTO_CAULDRON`).
pub const LEVEL_EVENT_DRIP_LAVA: i32 = 1046;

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

/// `canReceiveStalactiteDrip`: an empty cauldron takes either fluid, a water cauldron water;
/// powder snow and lava cauldrons (and other blocks) take nothing.
pub fn can_receive_drip(state: u16, fluid: DripFluid) -> bool {
    match reactor(state) {
        Reactor::Cauldron(CauldronKind::Empty) => true,
        Reactor::Cauldron(CauldronKind::Water) => fluid == DripFluid::Water,
        _ => false,
    }
}

/// The scheduled tick: the drip of a stalactite above fills it (see the module
/// documentation).
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let Some(tip) = dripstone::find_stalactite_tip_above_cauldron(world.as_dyn(), pos) else {
        return;
    };
    let Some(fluid) = dripstone::cauldron_fill_fluid(world.as_dyn(), tip) else {
        return;
    };
    if !can_receive_drip(state, fluid) {
        return;
    }
    let (new_state, event) = match (reactor(state), fluid) {
        (Reactor::Cauldron(CauldronKind::Empty), DripFluid::Water) => (
            default_of("minecraft:water_cauldron"),
            LEVEL_EVENT_DRIP_WATER,
        ),
        (Reactor::Cauldron(CauldronKind::Empty), DripFluid::Lava) => {
            (default_of("minecraft:lava_cauldron"), LEVEL_EVENT_DRIP_LAVA)
        }
        (Reactor::Cauldron(CauldronKind::Water), _) => {
            let level = get_int(state, "level").unwrap_or(MAX_FILL_LEVEL);
            if level >= MAX_FILL_LEVEL {
                return;
            }
            (
                Some(with_int(state, "level", level + 1)),
                LEVEL_EVENT_DRIP_WATER,
            )
        }
        _ => return,
    };
    let Some(new_state) = new_state else {
        return;
    };
    world.set_block_default(pos, new_state, UpdateFlags::ALL);
    world.context().events.push(WorldEvent::LevelEvent {
        event,
        pos,
        data: 0,
        global: false,
        except: None,
    });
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

    /// The level events in the outbox: `(event, pos)`.
    fn level_events(world: &MemoryWorld) -> Vec<(i32, BlockPos)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match *event {
                WorldEvent::LevelEvent { event, pos, .. } => Some((event, pos)),
                _ => None,
            })
            .collect()
    }

    /// A free-hanging stalactite tip of `block` at (8, 70, 8) under a root at 71 with
    /// `above` at 72; the tick of `cauldron` at `C` (six below the tip); returns the state
    /// after the tick and the level events.
    fn drip_tick(block: &str, above: u16, cauldron: u16) -> (u16, Vec<(i32, BlockPos)>) {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(8, 72, 8), above);
        world.put(BlockPos::new(8, 71, 8), s("stone"));
        world.put(
            BlockPos::new(8, 70, 8),
            crate::blocks::families::state::with(s(block), "vertical_direction", "down"),
        );
        world.put(C, cauldron);
        tick(&mut world, cauldron, C);
        (world.state(C), level_events(&world))
    }

    #[test]
    fn drip_tick_fills_by_kind() {
        let water = |level: i32| with_int(s("water_cauldron"), "level", level);
        let drip = |event| vec![(event, C)];
        let cases = [
            (
                "pointed_dripstone",
                s("water"),
                s("cauldron"),
                water(1),
                drip(1047),
            ),
            (
                "pointed_dripstone",
                s("lava"),
                s("cauldron"),
                s("lava_cauldron"),
                drip(1046),
            ),
            (
                "pointed_dripstone",
                s("mud"),
                s("cauldron"),
                water(1),
                drip(1047),
            ),
            (
                "pointed_dripstone",
                s("water"),
                water(1),
                water(2),
                drip(1047),
            ),
            ("pointed_dripstone", s("water"), water(3), water(3), vec![]),
            ("pointed_dripstone", s("lava"), water(1), water(1), vec![]),
            (
                "pointed_dripstone",
                s("water"),
                s("powder_snow_cauldron"),
                s("powder_snow_cauldron"),
                vec![],
            ),
            (
                "pointed_dripstone",
                s("lava"),
                s("lava_cauldron"),
                s("lava_cauldron"),
                vec![],
            ),
            (
                "pointed_dripstone",
                s("stone"),
                s("cauldron"),
                s("cauldron"),
                vec![],
            ),
            (
                "pointed_dripstone",
                with_int(s("water"), "level", 1),
                s("cauldron"),
                s("cauldron"),
                vec![],
            ),
            // Any free-hanging speleothem tip carries the fluid at the tick.
            (
                "sulfur_spike",
                s("water"),
                s("cauldron"),
                water(1),
                drip(1047),
            ),
        ];
        for (block, above, cauldron, after, events) in cases {
            assert_eq!(
                drip_tick(block, above, cauldron),
                (after, events),
                "{block} under {above}, cauldron {cauldron}"
            );
        }
    }

    /// No tip above, a blocked path, a waterlogged tip: nothing.
    #[test]
    fn drip_tick_needs_a_free_tip() {
        let mut world = MemoryWorld::new();
        world.put(C, s("cauldron"));
        tick(&mut world, s("cauldron"), C);
        assert_eq!(world.state(C), s("cauldron"));
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(8, 72, 8), s("water"));
        world.put(BlockPos::new(8, 71, 8), s("stone"));
        let tip = crate::blocks::families::state::with(
            s("pointed_dripstone"),
            "vertical_direction",
            "down",
        );
        world.put(BlockPos::new(8, 70, 8), tip);
        world.put(BlockPos::new(8, 67, 8), s("glass"));
        world.put(C, s("cauldron"));
        tick(&mut world, s("cauldron"), C);
        assert_eq!(world.state(C), s("cauldron"));
        world.put(BlockPos::new(8, 67, 8), s("air"));
        world.put(
            BlockPos::new(8, 70, 8),
            crate::blocks::families::state::with_bool(tip, "waterlogged", true),
        );
        tick(&mut world, s("cauldron"), C);
        assert_eq!(world.state(C), s("cauldron"));
        assert!(level_events(&world).is_empty());
    }
}
