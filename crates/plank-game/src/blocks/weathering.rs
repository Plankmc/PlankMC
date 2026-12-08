//! Copper weathering (design D33; package CA; `ChangeOverTimeBlock`, `WeatheringCopper`).
//!
//! Every unwaxed copper block (the probe classes `Weathering*`: full blocks, cut and chiseled
//! copper, slabs, stairs, doors, trapdoors, grates, bulbs, chains, bars, lanterns, lightning
//! rods, chests and golem statues) has an age: unaffected 0, exposed 1, weathered 2, oxidized
//! 3 ([`age`], counted from the probe's `weathering_next` chain). Its random tick
//! (`changeOverTime`, with the random-tick random):
//!
//! 1. passes one `nextFloat` below [`CHANGE_CHANCE`] (about once a day per block);
//! 2. scans the blocks within Manhattan distance [`SCAN_DISTANCE`] (itself excluded) for
//!    weathering blocks: any younger one aborts (no further draw); older and same-age ones
//!    are counted ([`chance`]);
//! 3. the chance is `((older + 1) / (older + same + 1))²`, times
//!    [`UNAFFECTED_CHANCE_MODIFIER`] for an unaffected block, all in `f32`; a second
//!    `nextFloat` below it moves the block to its next stage with the same properties
//!    ([`next_stage`], `setBlockAndUpdate`). An oxidized block draws and stays (vanilla never
//!    random-ticks it: the probe's flag is off).
//!
//! Doors weather from their lower half only (the upper half follows through its shape
//! update, [`crate::blocks::families::tier2_tools::door_half_follows`]); a copper chest
//! weathers unless it is the right half of a double chest (the left half's partner follows
//! through [`crate::blocks::families::tier2_tools::copper_chest_update`]), has no block entity
//! or has a viewer ([`chest_may_weather`]). Copper chests and golem statues keep their block
//! entity across the stage change ([`super::keeps_block_entity`]); Paper writes the change
//! through a block snapshot whose `place` then calls the kept block entity's `setChanged`,
//! which tells the comparators around it once more (the output-signal step). Waxed blocks are
//! other classes: they never tick. Paper's form event is not modelled (D2); copper golems
//! opening chests are M10.

use plank_types::BlockPos;

use crate::blocks::families::state::get;
use crate::blocks::families::tier2_tools::with_properties_of;
use crate::world::flags::UpdateFlags;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, block_id};

/// The first roll of a weathering random tick (`eachBlockOncePerDayChance`).
pub const CHANGE_CHANCE: f32 = 0.056_888_89;
/// The Manhattan radius of the neighbour scan (`ChangeOverTimeBlock.SCAN_DISTANCE`).
pub const SCAN_DISTANCE: i32 = 4;
/// The chance modifier of an unaffected block (`WeatheringCopper.getChanceModifier`).
pub const UNAFFECTED_CHANCE_MODIFIER: f32 = 0.75;
/// The age of the oxidized stage (`WeatherState.OXIDIZED`).
pub const OXIDIZED_AGE: u8 = 3;

/// Whether `state` is a weathering copper block (a probe class `Weathering*`: the unwaxed
/// copper blocks of every shape).
pub fn is_weathering(state: u16) -> bool {
    plank_data::physics::block_of_state(state).is_some_and(|b| b.class.starts_with("Weathering"))
}

/// The weathering age of `state` (`getAge().ordinal()`): 0 unaffected to 3 oxidized, `None`
/// for blocks that do not weather (waxed copper included).
pub fn age(state: u16) -> Option<u8> {
    let physics = plank_data::physics::block_of_state(state)?;
    if !physics.class.starts_with("Weathering") {
        return None;
    }
    let mut stages_left = 0;
    let mut next = physics.weathering_next_index();
    while let Some(index) = next {
        stages_left += 1;
        next = plank_data::physics::block(index)?.weathering_next_index();
    }
    OXIDIZED_AGE.checked_sub(stages_left)
}

/// `WeatheringCopper.getNext(state)`: the next stage's block with the properties of `state`;
/// `None` at the oxidized stage and for blocks that do not weather.
pub fn next_stage(state: u16) -> Option<u16> {
    let next = plank_data::physics::block_of_state(state)?.weathering_next_index()?;
    let default = plank_data::blocks::BLOCKS.get(next)?.default_state;
    Some(with_properties_of(default, state))
}

/// `WeatheringCopper.getPrevious(state)`: the previous stage's block with the properties of
/// `state` (M11c1 LT: lightning cleans copper); `None` at the unaffected stage and for blocks
/// that do not weather.
pub fn previous_stage(state: u16) -> Option<u16> {
    static PREVIOUS: std::sync::OnceLock<std::collections::HashMap<usize, usize>> =
        std::sync::OnceLock::new();
    let previous = PREVIOUS.get_or_init(|| {
        (0..plank_data::blocks::BLOCKS.len())
            .filter_map(|index| {
                let next = plank_data::physics::block(index)?.weathering_next_index()?;
                Some((next, index))
            })
            .collect()
    });
    if !is_weathering(state) {
        return None;
    }
    let index = previous.get(&plank_data::blocks::block_index(state)?)?;
    let default = plank_data::blocks::BLOCKS.get(*index)?.default_state;
    Some(with_properties_of(default, state))
}

/// `WeatheringCopper.getFirst(state)`: the unaffected stage of a weathering block with the
/// properties of `state` (`state` itself when it is unaffected or does not weather).
pub fn first_stage(state: u16) -> u16 {
    let mut first = state;
    while let Some(previous) = previous_stage(first) {
        first = previous;
    }
    first
}

/// The chance of the second roll for `state` at `pos` (`getNextState` before its draw):
/// `None` when a younger weathering block within [`SCAN_DISTANCE`] aborts it, or when `state`
/// does not weather.
pub fn chance(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> Option<f32> {
    let own = age(state)?;
    let (mut older, mut same) = (0_u16, 0_u16);
    for dx in -SCAN_DISTANCE..=SCAN_DISTANCE {
        let reach_y = SCAN_DISTANCE - dx.abs();
        for dy in -reach_y..=reach_y {
            let reach_z = reach_y - dy.abs();
            for dz in -reach_z..=reach_z {
                if (dx, dy, dz) == (0, 0, 0) {
                    continue;
                }
                let at = BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz);
                let Some(found) = age(world.state(at)) else {
                    continue;
                };
                match found.cmp(&own) {
                    std::cmp::Ordering::Less => return None,
                    std::cmp::Ordering::Greater => older += 1,
                    std::cmp::Ordering::Equal => same += 1,
                }
            }
        }
    }
    let base = f32::from(older + 1) / f32::from(older + same + 1);
    let modifier = if own == 0 {
        UNAFFECTED_CHANCE_MODIFIER
    } else {
        1.0
    };
    Some(base * base * modifier)
}

/// The random tick of a weathering copper block (see the module documentation).
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let Some(physics) = plank_data::physics::block_of_state(state) else {
        return;
    };
    match physics.class {
        "WeatheringCopperDoorBlock" if get(state, "half") != Some("lower") => return,
        "WeatheringCopperChestBlock" if !chest_may_weather(world.as_dyn(), state, pos) => return,
        _ => {}
    }
    change_over_time(world, state, pos, random);
}

/// `WeatheringCopperChestBlock.randomTick`'s gate: not the right half of a double chest, a
/// block entity in place and nobody viewing it (a player whose open menu shows this chest,
/// alone or as one half of a double chest).
pub fn chest_may_weather(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    get(state, "type") != Some("right")
        && world.block_entity(pos).is_some()
        && !world
            .container_viewers()
            .iter()
            .any(|viewer| viewer.target == pos || viewer.other_half == Some(pos))
}

/// `ChangeOverTimeBlock.changeOverTime` (see the module documentation).
pub fn change_over_time(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    if random.next_float() >= CHANGE_CHANCE {
        return;
    }
    let Some(chance) = chance(world.as_dyn(), state, pos) else {
        return;
    };
    if random.next_float() >= chance {
        return;
    }
    let Some(next) = next_stage(state) else {
        return;
    };
    world.set_block_default(pos, next, UpdateFlags::ALL);
    // Paper's snapshot `place`: the kept block entity's `setChanged` (its block is not air).
    if super::has_block_entity(next) && world.block_entity(pos).is_some() {
        crate::redstone::signal::update_neighbour_for_output_signal(world, pos, block_id(next));
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{BLOCKS, default_state};
    use plank_nbt::Tag;
    use plank_types::Vec3;

    use super::*;
    use crate::blocks::families::facing::chest_connected_direction;
    use crate::blocks::families::state::with;
    use crate::world::memory::MemoryWorld;
    use crate::world::{ContainerViewer, relative};

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const C: BlockPos = BlockPos::new(8, 64, 8);

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    /// A random-tick random whose first float passes the weathering roll and whose second is
    /// below `second` (`passes`) or at or above it (`!passes`).
    fn script(second: f32, passes: bool) -> SimpleRandom {
        (0..10_000_000)
            .map(SimpleRandom::new)
            .find(|random| {
                let mut copy = random.clone();
                copy.next_float() < CHANGE_CHANCE && (copy.next_float() < second) == passes
            })
            .unwrap()
    }

    fn random_tick_at(world: &mut MemoryWorld, pos: BlockPos, random: &mut SimpleRandom) {
        let state = world.state(pos);
        world.behaviour().random_tick(world, state, pos, random);
    }

    #[test]
    fn weathering_classes() {
        assert!(is_weathering(s("copper_block")));
        assert!(is_weathering(s("exposed_copper_door")));
        assert!(is_weathering(s("copper_chest")));
        assert!(!is_weathering(s("waxed_copper_block")));
        assert!(!is_weathering(s("stone")));
        assert_eq!(age(s("copper_block")), Some(0));
        assert_eq!(age(s("exposed_cut_copper_stairs")), Some(1));
        assert_eq!(age(s("weathered_copper_bulb")), Some(2));
        assert_eq!(age(s("oxidized_copper_golem_statue")), Some(3));
        assert_eq!(age(s("waxed_exposed_copper")), None);
        assert_eq!(next_stage(s("oxidized_copper")), None);
        assert_eq!(next_stage(s("waxed_copper_block")), None);
        let stairs = with(
            with(s("cut_copper_stairs"), "facing", "east"),
            "half",
            "top",
        );
        assert_eq!(
            next_stage(stairs),
            Some(with(
                with(s("exposed_cut_copper_stairs"), "facing", "east"),
                "half",
                "top"
            ))
        );
    }

    /// A chance case: the block at `C`, its weathering neighbours, the expected chance.
    type ChanceCase<'a> = (&'a str, &'a [(&'a str, BlockPos)], Option<f32>);

    /// The chance before the second draw, by hand, for neighbour layouts around `C`.
    #[test]
    fn copper_chance_table() {
        let third = 1.0_f32 / 3.0;
        let two_thirds = 2.0_f32 / 3.0;
        let three_quarters = 3.0_f32 / 4.0;
        let cases: [ChanceCase<'_>; 14] = [
            ("copper_block", &[], Some(0.75)),
            (
                "copper_block",
                &[("copper_block", p(9, 64, 8))],
                Some(0.1875),
            ),
            (
                "copper_block",
                &[("exposed_copper", p(9, 64, 8))],
                Some(0.75),
            ),
            (
                "copper_block",
                &[("exposed_copper", p(9, 64, 8)), ("cut_copper", p(8, 66, 8))],
                Some(two_thirds * two_thirds * 0.75),
            ),
            (
                "copper_block",
                &[
                    ("copper_block", p(7, 64, 8)),
                    ("copper_door", p(8, 64, 12)),
                    ("copper_chest", p(10, 65, 9)),
                ],
                Some(0.046_875),
            ),
            // Outside the Manhattan radius: (9, 66, 10) is 5 away; (10, 65, 9) is 4 away.
            (
                "copper_block",
                &[("copper_block", p(9, 66, 10))],
                Some(0.75),
            ),
            (
                "copper_block",
                &[("copper_block", p(10, 65, 9))],
                Some(0.1875),
            ),
            ("exposed_copper", &[], Some(1.0)),
            ("exposed_copper", &[("copper_bulb", p(8, 63, 8))], None),
            (
                "exposed_copper",
                &[
                    ("exposed_copper", p(9, 64, 8)),
                    ("exposed_lightning_rod", p(8, 64, 9)),
                ],
                Some(third * third),
            ),
            (
                "exposed_copper",
                &[
                    ("oxidized_copper", p(9, 64, 8)),
                    ("weathered_copper_grate", p(7, 64, 8)),
                    ("exposed_copper_chain", p(8, 65, 8)),
                ],
                Some(three_quarters * three_quarters),
            ),
            // Waxed copper and other blocks do not count.
            (
                "weathered_copper",
                &[("waxed_copper_block", p(9, 64, 8)), ("stone", p(7, 64, 8))],
                Some(1.0),
            ),
            (
                "oxidized_copper",
                &[("oxidized_cut_copper", p(9, 64, 8))],
                Some(0.25),
            ),
            ("waxed_copper_block", &[], None),
        ];
        for (own, neighbours, expected) in cases {
            let mut world = MemoryWorld::new();
            world.put(C, s(own));
            for (name, at) in neighbours {
                world.put(*at, s(name));
            }
            assert_eq!(chance(&world, s(own), C), expected, "{own} {neighbours:?}");
        }
    }

    /// The draws of the random tick: a failed first roll draws one float; a younger neighbour
    /// stops after the first; otherwise the second roll decides the next stage (flags 3).
    #[test]
    fn weathering_rolls_scripted() {
        let mut world = MemoryWorld::new();
        world.put(C, s("copper_block"));
        random_tick_at(&mut world, C, &mut script(0.75, true));
        assert_eq!(world.state(C), s("exposed_copper"));
        assert_eq!(world.changed(), &[C]);

        let mut world = MemoryWorld::new();
        world.put(C, s("copper_block"));
        random_tick_at(&mut world, C, &mut script(0.75, false));
        assert_eq!(world.state(C), s("copper_block"));

        let mut random = (0..1_000)
            .map(SimpleRandom::new)
            .find(|r| r.clone().next_float() >= CHANGE_CHANCE)
            .unwrap();
        let mut expected = random.clone();
        expected.next_float();
        random_tick_at(&mut world, C, &mut random);
        assert_eq!(random, expected, "one draw");

        world.put(p(9, 64, 8), s("waxed_copper_block"));
        world.put(p(8, 60, 8), s("copper_block"));
        world.put(C, s("exposed_copper"));
        let mut random = script(1.0, true);
        let mut expected = random.clone();
        expected.next_float();
        random_tick_at(&mut world, C, &mut random);
        assert_eq!(random, expected, "aborted by the younger block four below");
        assert_eq!(world.state(C), s("exposed_copper"));

        // The upper half of a door never weathers; the lower half takes the upper along.
        let door = with(s("copper_door"), "facing", "south");
        let (lower, upper) = (with(door, "half", "lower"), with(door, "half", "upper"));
        let mut world = MemoryWorld::new();
        world.put(p(8, 63, 8), s("stone"));
        world.put(C, lower);
        world.put(p(8, 65, 8), upper);
        random_tick_at(&mut world, p(8, 65, 8), &mut script(1.0, true));
        assert_eq!(world.state(p(8, 65, 8)), upper);
        // The upper half is the same age: the chance is (1/2)² × 0.75.
        random_tick_at(&mut world, C, &mut script(0.1875, true));
        let exposed = with(s("exposed_copper_door"), "facing", "south");
        assert_eq!(world.state(C), with(exposed, "half", "lower"));
        assert_eq!(world.state(p(8, 65, 8)), with(exposed, "half", "upper"));
    }

    #[test]
    fn waxed_never_ticks() {
        let waxed: Vec<_> = BLOCKS.iter().filter(|b| b.name.contains("waxed")).collect();
        assert!(waxed.len() >= 60, "{} waxed blocks", waxed.len());
        for block in waxed {
            for offset in 0..block.state_count() {
                let state = block.first_state + u16::try_from(offset).unwrap();
                assert!(
                    !plank_data::physics::state(state).unwrap().random_ticks,
                    "{} is never random-ticked",
                    block.name
                );
            }
            let state = block.default_state;
            assert!(!is_weathering(state));
            let mut world = MemoryWorld::new();
            world.put(C, state);
            let mut random = script(1.0, true);
            let before = random.clone();
            random_tick_at(&mut world, C, &mut random);
            assert_eq!(world.state(C), state, "{}", block.name);
            assert_eq!(random, before, "{} draws nothing", block.name);
        }
        // The oxidized stage is not random-ticked either.
        assert!(
            !plank_data::physics::state(s("oxidized_copper"))
                .unwrap()
                .random_ticks
        );
        assert!(
            plank_data::physics::state(s("copper_block"))
                .unwrap()
                .random_ticks
        );
    }

    /// A copper chest with a marked block entity at `pos`.
    fn chest_at(world: &mut MemoryWorld, pos: BlockPos, state: u16) {
        world.set_block_default(pos, state, UpdateFlags::ALL);
        world
            .block_entity_mut(pos)
            .expect("a copper chest has a block entity")
            .nbt
            .insert("plank_marker", Tag::Int(pos.x));
    }

    #[test]
    fn copper_chest_keeps_block_entity() {
        // A single chest: the next stage, same properties, the same block entity.
        let chest = with(s("copper_chest"), "facing", "east");
        let mut world = MemoryWorld::new();
        chest_at(&mut world, C, chest);
        let before = world.block_entity(C).cloned().unwrap();
        random_tick_at(&mut world, C, &mut script(0.75, true));
        assert_eq!(
            world.state(C),
            with(s("exposed_copper_chest"), "facing", "east")
        );
        assert_eq!(world.block_entity(C), Some(&before));

        // A viewer stops it.
        let mut world = MemoryWorld::new();
        chest_at(&mut world, C, chest);
        world.set_container_viewers(vec![ContainerViewer {
            entity_id: 1,
            target: C,
            other_half: None,
            eyes: Vec3::new(8.5, 65.6, 6.5),
            interaction_range: 4.5,
        }]);
        random_tick_at(&mut world, C, &mut script(0.75, true));
        assert_eq!(world.state(C), chest);

        // A double chest: the right half never ticks; the left half weathers and the right
        // half follows; both keep their block entities.
        let left = with(with(s("copper_chest"), "facing", "north"), "type", "left");
        let right = with(left, "type", "right");
        let right_pos = relative(C, chest_connected_direction(left).unwrap());
        let mut world = MemoryWorld::new();
        chest_at(&mut world, C, left);
        chest_at(&mut world, right_pos, right);
        let (left_entity, right_entity) = (
            world.block_entity(C).cloned().unwrap(),
            world.block_entity(right_pos).cloned().unwrap(),
        );
        random_tick_at(&mut world, right_pos, &mut script(1.0, true));
        assert_eq!(world.state(right_pos), right);
        // The two halves are the same age: (1/2)² × 0.75.
        random_tick_at(&mut world, C, &mut script(0.1875, true));
        let exposed_left = with(
            with(s("exposed_copper_chest"), "facing", "north"),
            "type",
            "left",
        );
        assert_eq!(world.state(C), exposed_left);
        assert_eq!(world.state(right_pos), with(exposed_left, "type", "right"));
        assert_eq!(world.block_entity(C), Some(&left_entity));
        assert_eq!(world.block_entity(right_pos), Some(&right_entity));

        // A golem statue keeps its block entity too.
        let statue = s("copper_golem_statue");
        let mut world = MemoryWorld::new();
        world.set_block_default(C, statue, UpdateFlags::ALL);
        let before = world
            .block_entity(C)
            .cloned()
            .expect("a statue block entity");
        random_tick_at(&mut world, C, &mut script(0.75, true));
        assert_eq!(world.state(C), s("exposed_copper_golem_statue"));
        assert_eq!(world.block_entity(C), Some(&before));
    }
}
